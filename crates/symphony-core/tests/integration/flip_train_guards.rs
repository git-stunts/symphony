//! Pure `symphony-core` unit tests for Issue #11 pre-departure `flip-train` guards.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::{BTreeMap, BTreeSet};

use symphony_core::error::{CoreError, DomainError, ExitCode};
use symphony_core::graph::extract_plan_admission;
use symphony_core::model::{
    ConcertId, ConcertState, DagContainer, DiscoveriesContainer, EjectionHold, EjectionHoldStatus,
    IssueId, IssueSelector, Oid, ReviewPolicy, TaskaliskDag, TrainIssueRecord, TrainLimits,
    TrainSlug,
};
use symphony_core::state::{
    BoardedIssueSpec, ClaimNextInput, EjectInput, FlipTrainInput, InitInput, MergeToTrainInput,
    ReconcileInput, UnparkInput, apply_eject, apply_flip_train, apply_merge_to_train,
    apply_reconcile, apply_unpark, init_concert, plan_claim_next,
};

const CHAIN_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "1111111111111111111111111111111111111111111111111111111111111111",
  "source": { "repository": "example/chain", "roots": [] },
  "nodes": [
    { "id": "example/chain#1", "title": "Task A", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#2", "title": "Task B", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#3", "title": "Task C", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#9", "title": "Unrelated U", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "reduced": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/chain#1", "example/chain#9"],
  "critical_path": ["example/chain#1", "example/chain#2", "example/chain#3"]
}"#;

const CHAIN_PLAN_JSONL: &str = r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01COREFLIP0000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01COREFLIP0000000000000001","rank":1,"wave":0,"id":"example/chain#1","title":"Task A","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01COREFLIP0000000000000001","rank":2,"wave":0,"id":"example/chain#9","title":"Unrelated U","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01COREFLIP0000000000000001","wave":1,"id":"example/chain#2","title":"Task B","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000004,"seq":5,"run":"01COREFLIP0000000000000001","wave":2,"id":"example/chain#3","title":"Task C","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000005,"seq":6,"run":"01COREFLIP0000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
"#;

fn sha1(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 40).collect::<String>()).expect("oid")
}

fn init_chain_concert(
    cid: &str,
    adopted: bool,
    boarded: Vec<BoardedIssueSpec>,
) -> (DagContainer, ConcertState, DiscoveriesContainer) {
    let dag = TaskaliskDag::from_json_str(CHAIN_DAG_JSON).expect("dag");
    let adm =
        extract_plan_admission(CHAIN_PLAN_JSONL, &dag, &BTreeMap::new(), None).expect("admission");
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse(cid).expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: format!("train/{cid}/a"),
            train_worktree: format!("/tmp/wt/{cid}/train-a"),
            adopted_train: adopted,
            boarded,
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag,
            admission: adm,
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
    (init.dag_container, init.state, init.discoveries)
}

fn claim_and_board_next(
    dag: &DagContainer,
    state: &ConcertState,
    holder: &str,
    merge_char: char,
    now: &str,
) -> (ConcertState, String) {
    let claimed = plan_claim_next(
        dag,
        state,
        &[],
        &[],
        &ClaimNextInput {
            holder: holder.to_owned(),
            skip_normalized: BTreeSet::new(),
            now: now.to_owned(),
        },
    )
    .expect("claim-next");
    let issue = claimed.selected.id;
    let merged = apply_merge_to_train(
        dag,
        &claimed.state,
        std::slice::from_ref(&claimed.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse(&issue).expect("issue id"),
            branch: claimed.claim.branch.clone(),
            merge_sha: sha1(merge_char),
            claim: claimed.claim.clone(),
            train_max: 5,
            now: now.to_owned(),
        },
    )
    .expect("merge-to-train");
    (merged.state, issue)
}

#[test]
fn apply_flip_train_refuses_empty_active_train_and_missing_train_issues_key() {
    // Oracle: Issue #11 Acceptance 1 — empty train_issues[active_slug] fails closed with exit 1.
    let (_, mut state, _) = init_chain_concert("empty1", false, Vec::new());

    let err = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:01:00Z".to_owned(),
        },
    )
    .expect_err("empty active train must be refused");
    assert_eq!(err.exit_code(), ExitCode::Domain);
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::TrainEmpty { ref concert_id, ref slug })
            if concert_id == "empty1" && slug == "a"
    ));
    assert!(err.to_string().contains("empty train 'a'"));

    // Also refuse when train_issues lacks an entry for active_train.slug altogether.
    state.train_issues.remove("a");
    let missing_err = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect_err("missing train_issues key must be treated as empty and refused");
    assert!(matches!(
        missing_err,
        CoreError::Domain(DomainError::TrainEmpty { .. })
    ));
}

#[test]
fn apply_flip_train_refuses_train_emptied_by_ejection() {
    // Oracle: Issue #11 Test plan Edge — ejecting all boarded issues empties the active train.
    let (dag, state, disc) = init_chain_concert("ejempty", false, Vec::new());
    let (state, issue1) = claim_and_board_next(&dag, &state, "w1", '1', "2026-12-29T00:01:00Z");
    assert_eq!(issue1, "example/chain#1");

    let ej = apply_eject(
        &dag,
        &state,
        &disc,
        &[],
        &EjectInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            issue: IssueId::parse("example/chain#1").expect("id"),
            merge_sha: sha1('1'),
            revert_sha: sha1('f'),
            reason: "bad commit".to_owned(),
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect("eject #1");

    let err = apply_flip_train(
        &ej.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:03:00Z".to_owned(),
        },
    )
    .expect_err("train emptied by ejection must be refused");
    assert_eq!(err.exit_code(), ExitCode::Domain);
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::TrainEmpty { .. })
    ));
}

#[test]
fn apply_flip_train_refuses_held_boarded_task_and_succeeds_after_reconcile() {
    // Oracle: Issue #11 Acceptance 2 & 3 — held boarded issue blocks departure; reconcile unblocks.
    let (dag, state, disc) = init_chain_concert("heldrec", false, Vec::new());
    let (state, i1) = claim_and_board_next(&dag, &state, "w1", '1', "2026-12-29T00:01:00Z");
    // Flip a -> b before boarding Wave 1 #2 (Issue #25 anti-chain wave boundary).
    let state = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:01:30Z".to_owned(),
        },
    )
    .expect("flip a -> b")
    .state;
    let (state, i9) = claim_and_board_next(&dag, &state, "w2", '9', "2026-12-29T00:02:00Z");
    let (state, i2) = claim_and_board_next(&dag, &state, "w1", '2', "2026-12-29T00:03:00Z");
    assert_eq!(
        (i1.as_str(), i9.as_str(), i2.as_str()),
        ("example/chain#1", "example/chain#9", "example/chain#2")
    );

    let ej = apply_eject(
        &dag,
        &state,
        &disc,
        &[],
        &EjectInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            issue: IssueId::parse("example/chain#1").expect("id"),
            merge_sha: sha1('1'),
            revert_sha: sha1('f'),
            reason: "A regression".to_owned(),
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect("eject #1");

    let err = apply_flip_train(
        &ej.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
    )
    .expect_err("held boarded task must block flip-train");
    assert_eq!(err.exit_code(), ExitCode::Domain);
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::TrainHasEjectionHolds {
            ref concert_id,
            ref slug,
            ref held_issues,
        }) if concert_id == "heldrec"
            && slug == "b"
            && held_issues == &vec!["example/chain#2".to_owned()]
    ));
    assert!(err.to_string().contains("example/chain#2"));

    // Restore #1 and reconcile #2 -> flip-train succeeds.
    let unparked = apply_unpark(
        &ej.state,
        &UnparkInput {
            issue: IssueId::parse("example/chain#1").expect("id"),
            reason: None,
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect("unpark #1");
    let (state, re1) =
        claim_and_board_next(&dag, &unparked.state, "w1", 'a', "2026-12-29T00:07:00Z");
    assert_eq!(re1, "example/chain#1");

    let rec = apply_reconcile(
        &dag,
        &state,
        &[],
        &[],
        &ReconcileInput {
            issue: IssueId::parse("example/chain#2").expect("id"),
            reason: Some("verified".to_owned()),
            now: "2026-12-29T00:08:00Z".to_owned(),
        },
    )
    .expect("reconcile #2");

    let flipped = apply_flip_train(
        &rec.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:09:00Z".to_owned(),
        },
    )
    .expect("flip-train must succeed after reconcile");
    assert_eq!(flipped.new_active_train.slug.as_str(), "c");
}

#[test]
fn apply_flip_train_succeeds_after_ejecting_held_descendant_on_non_empty_train() {
    // Oracle: Issue #11 Acceptance 3 — ejecting held descendant leaves clean boarded work -> allowed.
    let (dag, state, disc) = init_chain_concert("ejdesc", false, Vec::new());
    let (state, _) = claim_and_board_next(&dag, &state, "w1", '1', "2026-12-29T00:01:00Z");
    let state = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:01:30Z".to_owned(),
        },
    )
    .expect("flip a -> b")
    .state;
    let (state, _) = claim_and_board_next(&dag, &state, "w2", '9', "2026-12-29T00:02:00Z");
    let (state, _) = claim_and_board_next(&dag, &state, "w1", '2', "2026-12-29T00:03:00Z");

    let ej1 = apply_eject(
        &dag,
        &state,
        &disc,
        &[],
        &EjectInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            issue: IssueId::parse("example/chain#1").expect("id"),
            merge_sha: sha1('1'),
            revert_sha: sha1('e'),
            reason: "A failed".to_owned(),
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect("eject #1");
    assert!(matches!(
        apply_flip_train(
            &ej1.state,
            &FlipTrainInput {
                next_slug: None,
                now: "2026-12-29T00:05:00Z".to_owned(),
            },
        ),
        Err(CoreError::Domain(DomainError::TrainHasEjectionHolds { .. }))
    ));

    let ej2 = apply_eject(
        &dag,
        &ej1.state,
        &ej1.discoveries,
        &[],
        &EjectInput {
            train_slug: TrainSlug::parse("b").expect("b"),
            issue: IssueId::parse("example/chain#2").expect("id"),
            merge_sha: sha1('2'),
            revert_sha: sha1('d'),
            reason: "drop stale B".to_owned(),
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect("eject #2");

    let flipped = apply_flip_train(
        &ej2.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:07:00Z".to_owned(),
        },
    )
    .expect("flip-train succeeds once held descendant is ejected and #9 remains boarded");
    assert_eq!(flipped.new_active_train.slug.as_str(), "c");
}

#[test]
fn apply_flip_train_matches_ejection_holds_case_insensitively_and_lists_all_held_issues() {
    // Oracle: Issue #11 Known failure modes — Owner/Repo#N vs owner/repo#N mismatch must still refuse.
    let (_, mut state, _) = init_chain_concert("casematch", false, Vec::new());
    state.train_issues.insert(
        "a".to_owned(),
        vec![
            TrainIssueRecord {
                issue: "Example/Chain#3".to_owned(),
                issue_num: 3,
                branch: Some("symphony/casematch/issue-3".to_owned()),
                merge_sha: Some(sha1('3').as_str().to_owned()),
                adopted: None,
                merged_at: "2026-12-29T00:01:00Z".to_owned(),
            },
            TrainIssueRecord {
                issue: "example/chain#2".to_owned(),
                issue_num: 2,
                branch: Some("symphony/casematch/issue-2".to_owned()),
                merge_sha: Some(sha1('2').as_str().to_owned()),
                adopted: None,
                merged_at: "2026-12-29T00:02:00Z".to_owned(),
            },
        ],
    );
    // Hold #3 keyed in lowercase while train_issues has MixedCase;
    // Hold #2 keyed in UPPERCASE while train_issues has lowercase.
    state.ejection_holds.insert(
        "example/chain#3".to_owned(),
        EjectionHold {
            issue: "example/chain#3".to_owned(),
            status: EjectionHoldStatus::Merged,
            ejected_prerequisites: vec!["example/chain#1".to_owned()],
            reason: "prereq ejected".to_owned(),
            ticket_id: "D-001".to_owned(),
            held_at: "2026-12-29T00:03:00Z".to_owned(),
        },
    );
    state.ejection_holds.insert(
        "EXAMPLE/CHAIN#2".to_owned(),
        EjectionHold {
            issue: "EXAMPLE/CHAIN#2".to_owned(),
            status: EjectionHoldStatus::Merged,
            ejected_prerequisites: vec!["example/chain#1".to_owned()],
            reason: "prereq ejected".to_owned(),
            ticket_id: "D-001".to_owned(),
            held_at: "2026-12-29T00:03:00Z".to_owned(),
        },
    );

    let err = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect_err("case-mismatched ejection_holds must still refuse flip-train");

    assert!(matches!(
        err,
        CoreError::Domain(DomainError::TrainHasEjectionHolds { ref held_issues, .. })
            if held_issues == &vec!["example/chain#2".to_owned(), "Example/Chain#3".to_owned()]
    ));
    let rendered = err.to_string();
    assert!(rendered.contains("example/chain#2"));
    assert!(rendered.contains("Example/Chain#3"));
}

#[test]
fn apply_flip_train_allows_hold_on_claimed_unboarded_task_or_other_train_only() {
    // Oracle: Issue #11 Test plan Edge — holds outside train_issues[active_slug] do not block departure.
    let (dag, state, disc) = init_chain_concert("claimedonly", false, Vec::new());
    let (state, _) = claim_and_board_next(&dag, &state, "w1", '1', "2026-12-29T00:01:00Z");
    let (state, _) = claim_and_board_next(&dag, &state, "w2", '9', "2026-12-29T00:02:00Z");

    // Claim #2 without boarding it.
    let c2 = plan_claim_next(
        &dag,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w3".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:03:00Z".to_owned(),
        },
    )
    .expect("claim #2");
    assert_eq!(c2.selected.id, "example/chain#2");

    // Eject #1 -> #2 gets a Claimed hold; train a has #9 cleanly boarded.
    let ej = apply_eject(
        &dag,
        &c2.state,
        &disc,
        std::slice::from_ref(&c2.claim),
        &EjectInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            issue: IssueId::parse("example/chain#1").expect("id"),
            merge_sha: sha1('1'),
            revert_sha: sha1('f'),
            reason: "A broken".to_owned(),
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect("eject #1");
    assert_eq!(
        ej.state.ejection_holds["example/chain#2"].status,
        EjectionHoldStatus::Claimed
    );

    let flipped = apply_flip_train(
        &ej.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
    )
    .expect("claimed-but-unboarded hold must not block flip-train");
    assert_eq!(flipped.new_active_train.slug.as_str(), "b");

    // Also verify a hold on an in-flight train's boarded issue does not block active train b
    // when train b itself has a clean boarded issue.
    let mut state_b = flipped.state;
    state_b.train_limits = Some(
        state_b
            .effective_train_limits()
            .with_max_in_flight_trains(2)
            .expect("cap 2"),
    );
    state_b.train_issues.insert(
        "b".to_owned(),
        vec![TrainIssueRecord {
            issue: "example/chain#3".to_owned(),
            issue_num: 3,
            branch: Some("symphony/claimedonly/issue-3".to_owned()),
            merge_sha: Some(sha1('3').as_str().to_owned()),
            adopted: None,
            merged_at: "2026-12-29T00:06:00Z".to_owned(),
        }],
    );
    state_b.ejection_holds.insert(
        "example/chain#9".to_owned(),
        EjectionHold {
            issue: "example/chain#9".to_owned(),
            status: EjectionHoldStatus::Merged,
            ejected_prerequisites: vec!["example/chain#1".to_owned()],
            reason: "hold on in-flight train a issue".to_owned(),
            ticket_id: "D-002".to_owned(),
            held_at: "2026-12-29T00:06:00Z".to_owned(),
        },
    );

    let flipped_c = apply_flip_train(
        &state_b,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:07:00Z".to_owned(),
        },
    )
    .expect("hold on in-flight train issue must not block clean active train");
    assert_eq!(flipped_c.new_active_train.slug.as_str(), "c");
}

#[test]
fn apply_flip_train_allows_adopted_train_with_boarded_issues() {
    // Oracle: Issue #11 Test plan Edge — adopted train with --boarded issues is non-empty -> allowed.
    let (_, state, _) = init_chain_concert(
        "adopted1",
        true,
        vec![BoardedIssueSpec {
            selector: IssueSelector::parse("example/chain#1").expect("selector"),
            merge_sha: None,
        }],
    );

    let flipped = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:01:00Z".to_owned(),
        },
    )
    .expect("adopted train with boarded issue must be allowed to flip");
    assert_eq!(flipped.new_active_train.slug.as_str(), "b");
}
