//! Pure domain tests for the anti-chain wave-boundary boarding invariant (Issue #25):
//! direct/transitive prerequisite checks, cycle safety, deep chains, sibling boarding,
//! ejection interaction, and diamond DAG 3-train partitioning.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "unit tests assert loudly on graph and state-machine invariants"
)]

use std::collections::{BTreeMap, BTreeSet};

use symphony_core::error::{CoreError, DomainError, ExitCode};
use symphony_core::graph::{
    AdmissionPolicy, build_admission_from_dag_only, find_wave_boundary_blockers,
};
use symphony_core::json::{JsonObject, JsonValue};
use symphony_core::model::{
    ConcertId, IssueId, Oid, ReviewPolicy, TaskaliskDag, TrainIssueRecord, TrainLimits, TrainSlug,
};
use symphony_core::state::{
    BoardedIssueSpec, ClaimNextInput, FlipTrainInput, InitInput, MergeToTrainInput,
    apply_flip_train, apply_merge_to_train, init_concert, plan_claim_next,
    validate_board_preconditions,
};

const DIAMOND_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "4444444444444444444444444444444444444444444444444444444444444444",
  "source": { "repository": "example/wave", "roots": [] },
  "nodes": [
    { "id": "example/wave#1", "title": "Root U", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/wave#2", "title": "Branch V1", "state": "blocked", "status": "open", "wave": 1, "rank": 2 },
    { "id": "example/wave#3", "title": "Branch V2", "state": "blocked", "status": "open", "wave": 1, "rank": 3 },
    { "id": "example/wave#4", "title": "Join Z", "state": "blocked", "status": "open", "wave": 2, "rank": 4 },
    { "id": "example/wave#5", "title": "Sibling S", "state": "open", "status": "open", "wave": 0, "rank": 5 }
  ],
  "edges": {
    "declared": [
      { "from": "example/wave#1", "to": "example/wave#2" },
      { "from": "example/wave#1", "to": "example/wave#3" },
      { "from": "example/wave#2", "to": "example/wave#4" },
      { "from": "example/wave#3", "to": "example/wave#4" }
    ],
    "reduced": [
      { "from": "example/wave#1", "to": "example/wave#2" },
      { "from": "example/wave#1", "to": "example/wave#3" },
      { "from": "example/wave#2", "to": "example/wave#4" },
      { "from": "example/wave#3", "to": "example/wave#4" }
    ]
  },
  "frontier": ["example/wave#1", "example/wave#5"],
  "critical_path": ["example/wave#1", "example/wave#2", "example/wave#4"]
}"#;

fn sha1(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 40).collect::<String>()).expect("valid sha1")
}

fn init_from_dag(
    cid: &str,
    dag_json: &str,
    boarded: Vec<BoardedIssueSpec>,
) -> symphony_core::state::InitTransition {
    let dag = TaskaliskDag::from_json_str(dag_json).expect("valid dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    init_concert(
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
            adopted_train: !boarded.is_empty(),
            boarded,
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            train_limits: TrainLimits::default()
                .with_max_in_flight_trains(2)
                .expect("valid max_in_flight_trains"),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T18:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init")
}

fn boarded_rec(issue: &str, num: u64) -> TrainIssueRecord {
    TrainIssueRecord {
        issue: issue.to_owned(),
        issue_num: num,
        branch: Some(format!("symphony/c1/issue-{num}")),
        merge_sha: Some("1".repeat(40)),
        adopted: None,
        merged_at: "2026-12-29T18:00:00Z".to_owned(),
    }
}

#[test]
fn find_wave_boundary_blockers_detects_direct_and_transitive_prerequisites_and_ignores_siblings() {
    // Oracle: Issue #25 — transitive prerequisite closure of v intersecting train_issues[active_slug].
    let init = init_from_dag("wb1", DIAMOND_DAG_JSON, Vec::new());
    let dag_c = &init.dag_container;

    // Active train has U (#1) -> direct blocker for V1 (#2), transitive blocker for Z (#4), zero blocker for sibling S (#5).
    let on_train = vec![boarded_rec("example/wave#1", 1)];
    assert_eq!(
        find_wave_boundary_blockers(dag_c, &on_train, "example/wave#2"),
        vec!["example/wave#1"]
    );
    assert_eq!(
        find_wave_boundary_blockers(dag_c, &on_train, "EXAMPLE/WAVE#4"),
        vec!["example/wave#1"]
    );
    assert_eq!(
        find_wave_boundary_blockers(dag_c, &on_train, "example/wave#5"),
        Vec::<String>::new()
    );

    // Active train has both U (#1) and V1 (#2) (e.g. adopted train) -> both block Z (#4), sorted.
    let multi_on_train = vec![
        boarded_rec("example/wave#2", 2),
        boarded_rec("example/wave#1", 1),
    ];
    assert_eq!(
        find_wave_boundary_blockers(dag_c, &multi_on_train, "example/wave#4"),
        vec!["example/wave#1", "example/wave#2"]
    );
}

#[test]
fn find_wave_boundary_blockers_terminates_cleanly_on_cyclic_graphs_and_deep_chains() {
    // Oracle: Issue #25 known failure modes — cycle-safe iterative BFS must not loop or stack overflow.
    const DEPTH: usize = 150;
    let cyclic_raw = r#"{
      "nodes": [
        { "id": "cyc/g#1", "title": "A", "state": "open", "status": "open", "wave": 0 },
        { "id": "cyc/g#2", "title": "B", "state": "open", "status": "open", "wave": 1 },
        { "id": "cyc/g#3", "title": "C", "state": "open", "status": "open", "wave": 2 }
      ],
      "edges": {
        "declared": [
          { "from": "cyc/g#1", "to": "cyc/g#2" },
          { "from": "cyc/g#2", "to": "cyc/g#3" },
          { "from": "cyc/g#3", "to": "cyc/g#1" }
        ]
      }
    }"#;
    let cyc_init = init_from_dag("cyc1", cyclic_raw, Vec::new());
    let blockers = find_wave_boundary_blockers(
        &cyc_init.dag_container,
        &[boarded_rec("cyc/g#1", 1), boarded_rec("cyc/g#3", 3)],
        "cyc/g#3",
    );
    // Self-cycle must NOT flag cyc/g#3 as its own blocker, while cyc/g#1 IS reported.
    assert_eq!(blockers, vec!["cyc/g#1"]);

    // 150-node deep chain terminates iteratively without stack overflow.
    let mut nodes = Vec::with_capacity(DEPTH);
    let mut edges = Vec::with_capacity(DEPTH - 1);
    for i in 1..=DEPTH {
        let mut n = JsonObject::new();
        n.insert("id".to_owned(), JsonValue::from(format!("deep/g#{i}")));
        n.insert("title".to_owned(), JsonValue::from(format!("N{i}")));
        n.insert("state".to_owned(), JsonValue::from("open"));
        n.insert("status".to_owned(), JsonValue::from("open"));
        nodes.push(JsonValue::Object(n));
        if i > 1 {
            let mut e = JsonObject::new();
            e.insert(
                "from".to_owned(),
                JsonValue::from(format!("deep/g#{}", i - 1)),
            );
            e.insert("to".to_owned(), JsonValue::from(format!("deep/g#{i}")));
            edges.push(JsonValue::Object(e));
        }
    }
    let mut edges_obj = JsonObject::new();
    edges_obj.insert("declared".to_owned(), JsonValue::Array(edges));
    let mut dag_obj = JsonObject::new();
    dag_obj.insert("nodes".to_owned(), JsonValue::Array(nodes));
    dag_obj.insert("edges".to_owned(), JsonValue::Object(edges_obj));
    let deep_dag = TaskaliskDag::from_json(&JsonValue::Object(dag_obj)).expect("deep dag");
    let deep_adm = build_admission_from_dag_only(
        &deep_dag,
        &BTreeMap::new(),
        AdmissionPolicy::AllowUnadmitted,
    );
    let deep_init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("deepwb").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/deepwb/a".to_owned(),
            train_worktree: "/tmp/wt/deepwb/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag: deep_dag,
            admission: deep_adm,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T18:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("deep init");

    let deep_blockers = find_wave_boundary_blockers(
        &deep_init.dag_container,
        &[boarded_rec("deep/g#1", 1)],
        "deep/g#150",
    );
    assert_eq!(deep_blockers, vec!["deep/g#1"]);
}

#[test]
fn diamond_dag_enforces_three_clean_anti_chain_trains_and_allows_same_wave_siblings() {
    // Oracle: Issue #25 stress plan — u -> {v1, v2} -> z produces 3 anti-chain trains ([u, s], [v1, v2], [z]).
    let init = init_from_dag("dia1", DIAMOND_DAG_JSON, Vec::new());
    let dag_c = &init.dag_container;
    let mut state = init.state;

    // 1. Claim and board U (#1) on train a.
    let cu = plan_claim_next(
        dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T18:01:00Z".to_owned(),
        },
    )
    .expect("claim U");
    assert_eq!(cu.selected.id, "example/wave#1");
    state = cu.state;
    let mu = apply_merge_to_train(
        dag_c,
        &state,
        std::slice::from_ref(&cu.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/wave#1").expect("id"),
            branch: cu.claim.branch.clone(),
            merge_sha: sha1('1'),
            claim: cu.claim.clone(),
            train_max: 5,
            now: "2026-12-29T18:02:00Z".to_owned(),
        },
    )
    .expect("board U on a");
    state = mu.state;

    // 2. Claim V1 (#2), V2 (#3), and sibling S (#5) immediately at rolling-frontier speed!
    let cv1 = plan_claim_next(
        dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w2".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T18:03:00Z".to_owned(),
        },
    )
    .expect("claim V1");
    assert_eq!(cv1.selected.id, "example/wave#2");
    state = cv1.state;

    let cv2 = plan_claim_next(
        dag_c,
        &state,
        std::slice::from_ref(&cv1.claim),
        &[],
        &ClaimNextInput {
            holder: "w3".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T18:03:30Z".to_owned(),
        },
    )
    .expect("claim V2");
    assert_eq!(cv2.selected.id, "example/wave#3");
    state = cv2.state;

    let cs = plan_claim_next(
        dag_c,
        &state,
        &[cv1.claim.clone(), cv2.claim.clone()],
        &[],
        &ClaimNextInput {
            holder: "w4".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T18:03:45Z".to_owned(),
        },
    )
    .expect("claim S");
    assert_eq!(cs.selected.id, "example/wave#5");
    state = cs.state;

    // 3. Same-wave sibling S (#5) boards cleanly onto train a alongside U (#1)!
    let ms = apply_merge_to_train(
        dag_c,
        &state,
        &[cv1.claim.clone(), cv2.claim.clone(), cs.claim.clone()],
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/wave#5").expect("id"),
            branch: cs.claim.branch.clone(),
            merge_sha: sha1('5'),
            claim: cs.claim,
            train_max: 5,
            now: "2026-12-29T18:04:00Z".to_owned(),
        },
    )
    .expect("sibling S boards on train a");
    state = ms.state;

    // 4. Attempting to board V1 (#2) onto train a MUST fail with DomainError::WaveBoundary (exit 1)!
    let wb_err = validate_board_preconditions(
        dag_c,
        &state,
        &cv1.claim,
        &state.concert_id,
        &IssueId::parse("example/wave#2").expect("id"),
    )
    .expect_err("V1 must be refused on train a");
    assert_eq!(
        wb_err,
        DomainError::WaveBoundary {
            active_train: "train/dia1/a".to_owned(),
            blocking_boarded_issues: vec!["example/wave#1".to_owned()],
        }
    );
    let core_err: CoreError = wb_err.into();
    assert_eq!(core_err.exit_code(), ExitCode::Domain);

    // 5. Flip train a -> b; both V1 (#2) and V2 (#3) board cleanly onto train b!
    state = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T18:05:00Z".to_owned(),
        },
    )
    .expect("flip a -> b")
    .state;

    let mv1 = apply_merge_to_train(
        dag_c,
        &state,
        &[cv1.claim.clone(), cv2.claim.clone()],
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/wave#2").expect("id"),
            branch: cv1.claim.branch.clone(),
            merge_sha: sha1('2'),
            claim: cv1.claim,
            train_max: 5,
            now: "2026-12-29T18:06:00Z".to_owned(),
        },
    )
    .expect("V1 boards on b");
    state = mv1.state;

    let mv2 = apply_merge_to_train(
        dag_c,
        &state,
        std::slice::from_ref(&cv2.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/wave#3").expect("id"),
            branch: cv2.claim.branch.clone(),
            merge_sha: sha1('3'),
            claim: cv2.claim.clone(),
            train_max: 5,
            now: "2026-12-29T18:07:00Z".to_owned(),
        },
    )
    .expect("V2 boards on b");
    state = mv2.state;

    // 6. Claim Z (#4); boarding Z on train b fails naming BOTH V1 and V2!
    let cz = plan_claim_next(
        dag_c,
        &state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w5".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T18:08:00Z".to_owned(),
        },
    )
    .expect("claim Z");
    assert_eq!(cz.selected.id, "example/wave#4");
    state = cz.state;

    let z_err = apply_merge_to_train(
        dag_c,
        &state,
        std::slice::from_ref(&cz.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/wave#4").expect("id"),
            branch: cz.claim.branch.clone(),
            merge_sha: sha1('4'),
            claim: cz.claim.clone(),
            train_max: 5,
            now: "2026-12-29T18:09:00Z".to_owned(),
        },
    )
    .expect_err("Z must be refused on train b");
    assert_eq!(
        z_err,
        CoreError::Domain(DomainError::WaveBoundary {
            active_train: "train/dia1/b".to_owned(),
            blocking_boarded_issues: vec!["example/wave#2".to_owned(), "example/wave#3".to_owned(),],
        })
    );

    // 7. Flip train b -> c; Z (#4) boards cleanly on train c!
    state = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T18:10:00Z".to_owned(),
        },
    )
    .expect("flip b -> c")
    .state;
    let mz = apply_merge_to_train(
        dag_c,
        &state,
        std::slice::from_ref(&cz.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/wave#4").expect("id"),
            branch: cz.claim.branch.clone(),
            merge_sha: sha1('4'),
            claim: cz.claim.clone(),
            train_max: 5,
            now: "2026-12-29T18:11:00Z".to_owned(),
        },
    )
    .expect("Z boards on c");
    state = mz.state;

    // Verify 3 clean anti-chain trains!
    let a_ids: Vec<&str> = state.train_issues["a"]
        .iter()
        .map(|r| r.issue.as_str())
        .collect();
    let b_ids: Vec<&str> = state.train_issues["b"]
        .iter()
        .map(|r| r.issue.as_str())
        .collect();
    let c_ids: Vec<&str> = state.train_issues["c"]
        .iter()
        .map(|r| r.issue.as_str())
        .collect();
    assert_eq!(a_ids, vec!["example/wave#1", "example/wave#5"]);
    assert_eq!(b_ids, vec!["example/wave#2", "example/wave#3"]);
    assert_eq!(c_ids, vec!["example/wave#4"]);
}
