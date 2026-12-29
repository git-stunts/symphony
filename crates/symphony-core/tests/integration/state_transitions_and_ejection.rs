//! Pure state-machine transition tests covering the full concert lifecycle, ejection-hold
//! propagation, case-insensitive hold enforcement, foreign-concert claims, reconcile ordering,
//! and 120-node deep DAG chain stress without stack overflow.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    reason = "end-to-end state-machine scenario tests follow full multi-step workflows"
)]

use std::collections::{BTreeMap, BTreeSet};

use symphony_core::error::{CoreError, DomainError};
use symphony_core::graph::{
    AdmissionPolicy, FrontierContext, build_admission_from_dag_only, compute_frontier_details,
    compute_impacted_downstream, extract_plan_admission,
};
use symphony_core::json::{JsonObject, JsonValue};
use symphony_core::model::{
    ClaimPayload, ConcertId, DiscoveryKind, DiscoveryStatus, EjectionHoldStatus, IssueId,
    IssueSelector, Oid, ReviewPolicy, TaskaliskDag, TrainLimits, TrainSlug,
};
use symphony_core::state::{
    BoardedIssueSpec, ClaimNextInput, DiscoveryAddInput, DiscoveryFilter, DiscoveryResolveInput,
    EjectInput, FlipTrainInput, InitInput, MarkLandedInput, MergeToTrainInput, ParkInput,
    ReclaimInput, ReconcileInput, RefreshDagInput, UnparkInput, apply_discovery_add,
    apply_discovery_resolve, apply_eject, apply_flip_train, apply_mark_landed,
    apply_merge_to_train, apply_park, apply_reclaim, apply_reconcile, apply_refresh_dag,
    apply_unpark, filter_discoveries, init_concert, plan_claim_next, validate_board_preconditions,
    validate_eject_boarding,
};

const JOIN_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "2222222222222222222222222222222222222222222222222222222222222222",
  "source": { "repository": "example/join", "roots": [] },
  "nodes": [
    { "id": "example/join#1", "title": "Task A", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/join#2", "title": "Task B", "state": "blocked", "status": "open", "wave": 1, "rank": null },
    { "id": "example/join#3", "title": "Task C", "state": "blocked", "status": "open", "wave": 2, "rank": null },
    { "id": "example/join#4", "title": "Task D", "state": "blocked", "status": "open", "wave": 3, "rank": null },
    { "id": "example/join#5", "title": "Independent X", "state": "open", "status": "open", "wave": 0, "rank": 2 }
  ],
  "edges": {
    "declared": [
      { "from": "example/join#1", "to": "example/join#2" },
      { "from": "example/join#2", "to": "example/join#3" },
      { "from": "example/join#3", "to": "example/join#4" },
      { "from": "example/join#5", "to": "example/join#4" }
    ],
    "reduced": [
      { "from": "example/join#1", "to": "example/join#2" },
      { "from": "example/join#2", "to": "example/join#3" },
      { "from": "example/join#3", "to": "example/join#4" },
      { "from": "example/join#5", "to": "example/join#4" }
    ]
  },
  "frontier": ["example/join#1", "example/join#5"],
  "critical_path": ["example/join#1", "example/join#2", "example/join#3", "example/join#4"]
}"#;

const JOIN_PLAN_JSONL: &str = r#"
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"artifact_hash":"2222222222222222222222222222222222222222222222222222222222222222"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/join#1","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/join#5","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"id":"example/join#2","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"id":"example/join#3","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"id":"example/join#4","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
"#;

fn sha1(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 40).collect::<String>()).expect("valid sha1")
}

#[test]
fn ejection_holds_block_join_until_prereq_restored_and_descendants_reconciled_in_order() {
    // Oracle: test/test_ejection_holds.sh test_issue1_longer_chain_and_join_restore_reconcile_without_duplicate_claims
    let dag = TaskaliskDag::from_json_str(JOIN_DAG_JSON).expect("dag");
    let admission =
        extract_plan_admission(JOIN_PLAN_JSONL, &dag, &BTreeMap::new(), None).expect("admit");
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("ejl1").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/ejl1/a".to_owned(),
            train_worktree: "/tmp/wt/ejl1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag,
            admission,
            train_limits: TrainLimits::default()
                .with_max_in_flight_trains(2)
                .expect("valid max_in_flight_trains"),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init");

    let dag_c = init.dag_container;
    let mut state = init.state;
    let mut disc = init.discoveries;

    // Board A (#1), temporarily claim X (#5) to claim+board B (#2) and C (#3), then reclaim X (#5).
    let ca = plan_claim_next(
        &dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:01:00Z".to_owned(),
        },
    )
    .expect("claim A");
    assert_eq!(ca.selected.id, "example/join#1");
    state = ca.state;

    let ma = apply_merge_to_train(
        &dag_c,
        &state,
        std::slice::from_ref(&ca.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/join#1").expect("id"),
            branch: ca.claim.branch.clone(),
            merge_sha: sha1('a'),
            claim: ca.claim.clone(),
            train_max: 5,
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect("merge A");
    state = ma.state;

    let cx = plan_claim_next(
        &dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w2".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:03:00Z".to_owned(),
        },
    )
    .expect("claim X");
    assert_eq!(cx.selected.id, "example/join#5");
    state = cx.state;

    // Flip train a -> b before boarding Wave 1 B (#2), then b -> c before Wave 2 C (#3)
    // to honor the anti-chain wave-boundary invariant (Issue #25).
    state = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:03:30Z".to_owned(),
        },
    )
    .expect("flip a -> b")
    .state;

    // Claim & board B (#2) on train b, then flip b -> c and board C (#3) on train c while X is held.
    let cb = plan_claim_next(
        &dag_c,
        &state,
        std::slice::from_ref(&cx.claim),
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect("claim B");
    assert_eq!(cb.selected.id, "example/join#2");
    state = cb.state;
    let mb = apply_merge_to_train(
        &dag_c,
        &state,
        &[cx.claim.clone(), cb.claim.clone()],
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/join#2").expect("id"),
            branch: cb.claim.branch.clone(),
            merge_sha: sha1('b'),
            claim: cb.claim,
            train_max: 5,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
    )
    .expect("merge B");
    state = mb.state;

    state = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:05:30Z".to_owned(),
        },
    )
    .expect("flip b -> c")
    .state;

    let cc = plan_claim_next(
        &dag_c,
        &state,
        std::slice::from_ref(&cx.claim),
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect("claim C");
    assert_eq!(cc.selected.id, "example/join#3");
    state = cc.state;
    let mc = apply_merge_to_train(
        &dag_c,
        &state,
        &[cx.claim.clone(), cc.claim.clone()],
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/join#3").expect("id"),
            branch: cc.claim.branch.clone(),
            merge_sha: sha1('c'),
            claim: cc.claim,
            train_max: 5,
            now: "2026-12-29T00:07:00Z".to_owned(),
        },
    )
    .expect("merge C");
    state = mc.state;

    // Reclaim X (#5) so X stays open during ejection.
    let rx = apply_reclaim(
        &state,
        &ReclaimInput {
            claim: cx.claim,
            reason: Some("leave open".to_owned()),
            now: "2026-12-29T00:08:00Z".to_owned(),
        },
    )
    .expect("reclaim X");
    state = rx.state;

    // Seed a foreign-concert claim on D (#4) to verify foreign claims stay out of local ejection_holds!
    let foreign_claim = ClaimPayload::from_json_str(
        r#"{"issue":"example/join#4","issue_num":4,"concert_id":"other-concert","holder":"ext"}"#,
    )
    .expect("foreign claim");

    // Eject A (#1): wrong merge_sha must fail validation before mutation!
    let bad_eject = validate_eject_boarding(
        &state,
        &TrainSlug::parse("a").expect("a"),
        &IssueId::parse("example/join#1").expect("id"),
        &sha1('b'),
    )
    .expect_err("wrong merge_sha must fail validation");
    assert!(bad_eject.to_string().contains("does not match"));

    let ej = apply_eject(
        &dag_c,
        &state,
        &disc,
        std::slice::from_ref(&foreign_claim),
        &EjectInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            issue: IssueId::parse("example/join#1").expect("id"),
            merge_sha: sha1('a'),
            revert_sha: sha1('f'),
            reason: "A broken".to_owned(),
            now: "2026-12-29T00:09:00Z".to_owned(),
        },
    )
    .expect("eject A");
    state = ej.state;
    disc = ej.discoveries;

    assert_eq!(ej.impacted_merged, vec!["example/join#2", "example/join#3"]);
    assert!(ej.impacted_claimed.is_empty());
    assert_eq!(ej.impacted_foreign_claimed, vec!["example/join#4"]);
    assert_eq!(
        state.ejection_holds["example/join#2"].status,
        EjectionHoldStatus::Merged
    );
    assert_eq!(
        state.ejection_holds["example/join#3"].status,
        EjectionHoldStatus::Merged
    );
    assert!(!state.ejection_holds.contains_key("example/join#4"));

    // Independent join prerequisite X (#5) remains claimable and boardable.
    let cx2 = plan_claim_next(
        &dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w2".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:10:00Z".to_owned(),
        },
    )
    .expect("claim X");
    assert_eq!(cx2.selected.id, "example/join#5");
    state = cx2.state;
    let mx = apply_merge_to_train(
        &dag_c,
        &state,
        std::slice::from_ref(&cx2.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/join#5").expect("id"),
            branch: cx2.claim.branch.clone(),
            merge_sha: sha1('5'),
            claim: cx2.claim.clone(),
            train_max: 5,
            now: "2026-12-29T00:11:00Z".to_owned(),
        },
    )
    .expect("merge X");
    state = mx.state;

    // Even with X boarded and C in merged_tasks, D (#4) must NOT be on the frontier!
    let f_blocked =
        compute_frontier_details(&dag_c, &FrontierContext::from_state(&state), &[], &[]);
    assert!(f_blocked.eligible.is_empty());

    // Reconciling B while A is parked MUST fail closed!
    let rec_early = apply_reconcile(
        &dag_c,
        &state,
        &[],
        &[],
        &ReconcileInput {
            issue: IssueId::parse("example/join#2").expect("id"),
            reason: Some("premature".to_owned()),
            now: "2026-12-29T00:12:00Z".to_owned(),
        },
    )
    .expect_err("cannot reconcile B while A is unsatisfied");
    assert!(matches!(
        rec_early,
        DomainError::PrerequisitesUnsatisfied { .. }
    ));

    // Restore A: unpark -> claim -> merge-to-train!
    let unpark_a = apply_unpark(
        &state,
        &UnparkInput {
            issue: IssueId::parse("example/join#1").expect("id"),
            reason: Some("fixed A".to_owned()),
            now: "2026-12-29T00:13:00Z".to_owned(),
        },
    )
    .expect("unpark A");
    state = unpark_a.state;

    let ca2 = plan_claim_next(
        &dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:14:00Z".to_owned(),
        },
    )
    .expect("reclaim A");
    assert_eq!(ca2.selected.id, "example/join#1");
    state = ca2.state;
    let ma2 = apply_merge_to_train(
        &dag_c,
        &state,
        std::slice::from_ref(&ca2.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/join#1").expect("id"),
            branch: ca2.claim.branch.clone(),
            merge_sha: sha1('d'),
            claim: ca2.claim.clone(),
            train_max: 5,
            now: "2026-12-29T00:15:00Z".to_owned(),
        },
    )
    .expect("reboard A");
    state = ma2.state;

    // Out-of-order reconcile of C before B MUST fail closed!
    let rec_ooo = apply_reconcile(
        &dag_c,
        &state,
        &[],
        &[],
        &ReconcileInput {
            issue: IssueId::parse("example/join#3").expect("id"),
            reason: Some("out of order".to_owned()),
            now: "2026-12-29T00:16:00Z".to_owned(),
        },
    )
    .expect_err("cannot reconcile C before B");
    assert!(matches!(
        rec_ooo,
        DomainError::PrerequisitesUnsatisfied { .. }
    ));

    // Reconcile B (case-insensitively!) then C -> D unlocks ONLY after C is reconciled!
    let rec_b = apply_reconcile(
        &dag_c,
        &state,
        &[],
        &[],
        &ReconcileInput {
            issue: IssueId::parse("EXAMPLE/JOIN#2").expect("uppercase id"),
            reason: Some("B revalidated".to_owned()),
            now: "2026-12-29T00:17:00Z".to_owned(),
        },
    )
    .expect("reconcile B");
    assert_eq!(rec_b.frontier_remaining, 0);
    state = rec_b.state;

    let rec_c = apply_reconcile(
        &dag_c,
        &state,
        &[],
        &[],
        &ReconcileInput {
            issue: IssueId::parse("EXAMPLE/JOIN#3").expect("uppercase id"),
            reason: Some("C revalidated".to_owned()),
            now: "2026-12-29T00:18:00Z".to_owned(),
        },
    )
    .expect("reconcile C");
    assert_eq!(rec_c.newly_unlocked.len(), 1);
    assert_eq!(rec_c.newly_unlocked[0].id, "example/join#4");
    assert!(rec_c.remaining_ejection_holds.is_empty());

    // Discovery queue resolution round-trip.
    assert_eq!(filter_discoveries(&disc, DiscoveryFilter::Open).len(), 1);
    let resolved = apply_discovery_resolve(
        &rec_c.state,
        &disc,
        &DiscoveryResolveInput {
            ticket_id: ej.ticket.id,
            resolution: "A fixed and B,C reconciled".to_owned(),
            now: "2026-12-29T00:19:00Z".to_owned(),
        },
    )
    .expect("resolve discovery");
    assert_eq!(resolved.ticket.status, DiscoveryStatus::Resolved);
    assert!(filter_discoveries(&resolved.discoveries, DiscoveryFilter::Open).is_empty());
    assert_eq!(
        filter_discoveries(&resolved.discoveries, DiscoveryFilter::Resolved).len(),
        1
    );
}

#[test]
fn case_changed_refresh_keeps_claimed_hold_and_lifecycle_transitions_work() {
    let dag = TaskaliskDag::from_json_str(JOIN_DAG_JSON).expect("dag");
    let adm = extract_plan_admission(JOIN_PLAN_JSONL, &dag, &BTreeMap::new(), None).expect("admit");
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("ejcase").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/ejcase/a".to_owned(),
            train_worktree: "/tmp/wt/ejcase/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init");
    let mut state = init.state;
    let mut disc = init.discoveries;

    // Claim & board #1, claim #2 (claimed downstream), eject #1 -> #2 gets claimed ejection hold.
    let c1 = plan_claim_next(
        &init.dag_container,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:01:00Z".to_owned(),
        },
    )
    .expect("c1");
    state = c1.state;
    let m1 = apply_merge_to_train(
        &init.dag_container,
        &state,
        std::slice::from_ref(&c1.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/join#1").expect("id"),
            branch: c1.claim.branch.clone(),
            merge_sha: sha1('1'),
            claim: c1.claim.clone(),
            train_max: 1,
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect("m1");
    assert!(m1.train_ready_to_depart);
    state = m1.state;

    let mut skip = BTreeSet::new();
    skip.insert("example/join#5".to_owned());
    let c2 = plan_claim_next(
        &init.dag_container,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w2".to_owned(),
            skip_normalized: skip,
            now: "2026-12-29T00:03:00Z".to_owned(),
        },
    )
    .expect("c2");
    assert_eq!(c2.selected.id, "example/join#2");
    state = c2.state;

    let ej = apply_eject(
        &init.dag_container,
        &state,
        &disc,
        std::slice::from_ref(&c2.claim),
        &EjectInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            issue: IssueId::parse("example/join#1").expect("id"),
            merge_sha: sha1('1'),
            revert_sha: sha1('9'),
            reason: "regression".to_owned(),
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect("eject");
    state = ej.state;
    disc = ej.discoveries;
    assert_eq!(
        state.ejection_holds["example/join#2"].status,
        EjectionHoldStatus::Claimed
    );

    // Refresh with UPPERCASE repo casing -> validate_board_preconditions MUST still refuse!
    let upper_dag =
        TaskaliskDag::from_json_str(&JOIN_DAG_JSON.replace("example/join", "EXAMPLE/JOIN"))
            .expect("upper dag");
    let upper_adm = extract_plan_admission(
        &JOIN_PLAN_JSONL.replace("example/join", "EXAMPLE/JOIN"),
        &upper_dag,
        &BTreeMap::new(),
        None,
    )
    .expect("upper adm");
    let ref_tr = apply_refresh_dag(
        &state,
        RefreshDagInput {
            roadmap: None,
            explicit_repo: None,
            sem_capacities_override: BTreeMap::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag: upper_dag,
            admission: upper_adm,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
        std::slice::from_ref(&c2.claim),
        &[],
    )
    .expect("refresh upper");
    state = ref_tr.state;

    let board_err = validate_board_preconditions(
        &ref_tr.dag_container,
        &state,
        &c2.claim,
        &state.concert_id,
        &IssueId::parse("EXAMPLE/JOIN#2").expect("upper id"),
    )
    .expect_err("case-changed refresh must NOT bypass ejection_holds");
    assert!(matches!(board_err, DomainError::EjectionHoldActive { .. }));

    // Park #2 clears its `claimed` ejection hold and creates a discovery ticket.
    let parked = apply_park(
        &state,
        &disc,
        &ParkInput {
            issue: IssueId::parse("EXAMPLE/JOIN#2").expect("id"),
            kind: DiscoveryKind::Blocked,
            reason: "waiting on #1".to_owned(),
            evidence: Some("stderr log".to_owned()),
            active_claim: Some(c2.claim),
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect("park #2");
    assert!(!parked.state.ejection_holds.contains_key("example/join#2"));
    assert!(parked.state.parked_tasks.contains_key("EXAMPLE/JOIN#2"));
    state = parked.state;
    disc = parked.discoveries;

    // Train a is now empty (only #1 had been boarded and was ejected) -> flip-train refuses.
    let empty_flip = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:06:30Z".to_owned(),
        },
    )
    .expect_err("cannot flip emptied train a");
    assert!(matches!(
        empty_flip,
        CoreError::Domain(DomainError::TrainEmpty { .. })
    ));

    // Board independent task #5 onto train a, then flip train a -> b.
    let c5 = plan_claim_next(
        &ref_tr.dag_container,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w5".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:06:40Z".to_owned(),
        },
    )
    .expect("claim #5");
    assert_eq!(c5.selected.id, "EXAMPLE/JOIN#5");
    let m5 = apply_merge_to_train(
        &ref_tr.dag_container,
        &c5.state,
        std::slice::from_ref(&c5.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("EXAMPLE/JOIN#5").expect("id"),
            branch: c5.claim.branch.clone(),
            merge_sha: sha1('5'),
            claim: c5.claim.clone(),
            train_max: 5,
            now: "2026-12-29T00:06:50Z".to_owned(),
        },
    )
    .expect("board #5");
    state = m5.state;

    // Flip train a -> b, board restored #1 on b, mark a landed, verify duplicate flip-train & mark-landed fail.
    let flipped = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:07:00Z".to_owned(),
        },
    )
    .expect("flip a -> b");
    assert_eq!(flipped.new_active_train.slug.as_str(), "b");
    assert_eq!(flipped.state.in_flight_trains.len(), 1);
    state = flipped.state;

    let u1 = apply_unpark(
        &state,
        &UnparkInput {
            issue: IssueId::parse("EXAMPLE/JOIN#1").expect("id"),
            reason: None,
            now: "2026-12-29T00:07:10Z".to_owned(),
        },
    )
    .expect("unpark #1");
    let c1b = plan_claim_next(
        &ref_tr.dag_container,
        &u1.state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:07:20Z".to_owned(),
        },
    )
    .expect("re-claim #1");
    let m1b = apply_merge_to_train(
        &ref_tr.dag_container,
        &c1b.state,
        std::slice::from_ref(&c1b.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("EXAMPLE/JOIN#1").expect("id"),
            branch: c1b.claim.branch.clone(),
            merge_sha: sha1('b'),
            claim: c1b.claim.clone(),
            train_max: 5,
            now: "2026-12-29T00:07:30Z".to_owned(),
        },
    )
    .expect("board #1 on train b");
    state = m1b.state;

    // Train a is still in-flight (cap = 1) -> bumping cap to 2 lets us exercise duplicate-slug check.
    state.train_limits = Some(
        state
            .effective_train_limits()
            .with_max_in_flight_trains(2)
            .expect("cap 2"),
    );
    let dup_flip = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: Some(TrainSlug::parse("a").expect("a")),
            now: "2026-12-29T00:08:00Z".to_owned(),
        },
    )
    .expect_err("cannot reuse in-flight slug");
    assert!(matches!(
        dup_flip,
        CoreError::Domain(DomainError::TrainSlugAlreadyExists { .. })
    ));

    let landed = apply_mark_landed(
        &state,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T00:09:00Z".to_owned(),
        },
    )
    .expect("mark a landed");
    assert!(landed.state.in_flight_trains.is_empty());
    assert_eq!(landed.state.landed_trains.len(), 1);
    state = landed.state;

    let dup_land = apply_mark_landed(
        &state,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T00:10:00Z".to_owned(),
        },
    )
    .expect_err("cannot mark landed twice");
    assert!(matches!(dup_land, DomainError::TrainAlreadyLanded { .. }));

    // Standalone discovery-add increments ticket sequence and epoch.
    let added = apply_discovery_add(
        &state,
        &disc,
        &DiscoveryAddInput {
            issue: None,
            kind: DiscoveryKind::NewTask,
            reason: "follow-up benchmark".to_owned(),
            evidence: None,
            now: "2026-12-29T00:11:00Z".to_owned(),
        },
    );
    assert_eq!(added.ticket.id, "D-003");
    assert_eq!(added.state.epoch, state.epoch + 1);
}

#[test]
fn deep_120_node_dag_chain_traverses_iteratively_without_stack_overflow() {
    // Stress test from Issue #19 Test plan: 100+ node chain for transitive satisfaction & ejection impact.
    const DEPTH: usize = 120;
    let mut nodes = Vec::with_capacity(DEPTH);
    let mut edges = Vec::with_capacity(DEPTH - 1);
    let mut all_merged = Vec::with_capacity(DEPTH - 1);

    for i in 1..=DEPTH {
        let mut node = JsonObject::new();
        node.insert(
            "id".to_owned(),
            JsonValue::from(format!("stress/chain#{i}")),
        );
        node.insert("title".to_owned(), JsonValue::from(format!("Step {i}")));
        node.insert("state".to_owned(), JsonValue::from("open"));
        node.insert("status".to_owned(), JsonValue::from("open"));
        node.insert(
            "wave".to_owned(),
            JsonValue::from(u64::try_from(i - 1).unwrap()),
        );
        nodes.push(JsonValue::Object(node));

        if i > 1 {
            let mut edge = JsonObject::new();
            edge.insert(
                "from".to_owned(),
                JsonValue::from(format!("stress/chain#{}", i - 1)),
            );
            edge.insert(
                "to".to_owned(),
                JsonValue::from(format!("stress/chain#{i}")),
            );
            edges.push(JsonValue::Object(edge));
        }
        if i < DEPTH {
            all_merged.push(format!("stress/chain#{i}"));
        }
    }

    let mut edges_obj = JsonObject::new();
    edges_obj.insert("declared".to_owned(), JsonValue::Array(edges));
    let mut dag_obj = JsonObject::new();
    dag_obj.insert("nodes".to_owned(), JsonValue::Array(nodes));
    dag_obj.insert("edges".to_owned(), JsonValue::Object(edges_obj));

    let dag = TaskaliskDag::from_json(&JsonValue::Object(dag_obj)).expect("120-node dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("deep1").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/deep1/a".to_owned(),
            train_worktree: "/tmp/wt/deep1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init deep");

    // 1. All 1..119 merged -> node 120 is uniquely eligible on the frontier.
    let mut state = init.state;
    state.merged_tasks.clone_from(&all_merged);
    let ready = compute_frontier_details(
        &init.dag_container,
        &FrontierContext::from_state(&state),
        &[],
        &[],
    );
    assert_eq!(ready.eligible.len(), 1);
    assert_eq!(ready.eligible[0].id, "stress/chain#120");
    assert_eq!(ready.effective_satisfied.len(), 119);

    // 2. Impact analysis from node 1 reaches all 119 descendants (118 merged).
    let impact = compute_impacted_downstream(
        &init.dag_container,
        &state.merged_tasks,
        &[],
        "stress/chain#1",
    );
    assert_eq!(impact.all_descendants.len(), 119);
    assert_eq!(impact.impacted_merged.len(), 118);

    // 3. Removing node 1 from merged_tasks taints the entire chain 1..120 so node 120 is blocked
    //    (only unmerged root node 1 is eligible; once parked, the frontier becomes empty!).
    state.merged_tasks.retain(|id| id != "stress/chain#1");
    let tainted = compute_frontier_details(
        &init.dag_container,
        &FrontierContext::from_state(&state),
        &[],
        &[],
    );
    assert_eq!(tainted.eligible.len(), 1);
    assert_eq!(tainted.eligible[0].id, "stress/chain#1");
    assert_eq!(tainted.tainted.len(), 120);

    let parked_root = apply_park(
        &state,
        &init.discoveries,
        &ParkInput {
            issue: IssueId::parse("stress/chain#1").expect("id"),
            kind: DiscoveryKind::Failed,
            reason: "root failed".to_owned(),
            evidence: None,
            active_claim: None,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
    )
    .expect("park root");
    let empty_frontier = compute_frontier_details(
        &init.dag_container,
        &FrontierContext::from_state(&parked_root.state),
        &[],
        &[],
    );
    assert!(empty_frontier.eligible.is_empty());
    assert_eq!(empty_frontier.tainted.len(), 120);
}

#[test]
fn init_concert_ignores_merge_sha_of_discarded_duplicate_boarded_issue() {
    // Oracle: PR #29 review — `--boarded 1,1=SHA,2=SHA` discards duplicate issue #1 before reserving SHA.
    let dag = TaskaliskDag::from_json_str(JOIN_DAG_JSON).expect("valid dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let shared_sha = Oid::parse("1111111111111111111111111111111111111111").expect("oid");

    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("dup1").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/dup1/a".to_owned(),
            train_worktree: "/tmp/wt/dup1/train-a".to_owned(),
            adopted_train: true,
            boarded: vec![
                BoardedIssueSpec {
                    selector: IssueSelector::parse("1").expect("sel 1"),
                    merge_sha: None,
                },
                BoardedIssueSpec {
                    selector: IssueSelector::parse("1").expect("sel 1 dup"),
                    merge_sha: Some(shared_sha.clone()),
                },
                BoardedIssueSpec {
                    selector: IssueSelector::parse("2").expect("sel 2"),
                    merge_sha: Some(shared_sha.clone()),
                },
            ],
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag: dag.clone(),
            admission: adm.clone(),
            verify_cmd: None,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("discarded duplicate issue must not reserve merge SHA");

    let train_a = &init.state.train_issues["a"];
    assert_eq!(train_a.len(), 2);
    assert_eq!(train_a[0].issue, "example/join#1");
    assert_eq!(train_a[0].merge_sha, None);
    assert_eq!(train_a[1].issue, "example/join#2");
    assert_eq!(
        train_a[1].merge_sha.as_deref(),
        Some("1111111111111111111111111111111111111111")
    );

    // Assigning the same SHA to two distinct recorded issues must still fail.
    let dup_err = init_concert(
        InitInput {
            concert_id: ConcertId::parse("dup2").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/dup2/a".to_owned(),
            train_worktree: "/tmp/wt/dup2/train-a".to_owned(),
            adopted_train: true,
            boarded: vec![
                BoardedIssueSpec {
                    selector: IssueSelector::parse("1").expect("sel 1"),
                    merge_sha: Some(shared_sha.clone()),
                },
                BoardedIssueSpec {
                    selector: IssueSelector::parse("2").expect("sel 2"),
                    merge_sha: Some(shared_sha),
                },
            ],
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            verify_cmd: None,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect_err("duplicate SHA across two recorded issues must fail");
    assert!(matches!(
        dup_err,
        CoreError::Domain(DomainError::DuplicateBoardedMergeSha { .. })
    ));
}
