//! Pure `symphony-core` unit tests for Issue #26 `--max-in-flight-trains` backpressure.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::{BTreeMap, BTreeSet};

use symphony_core::error::{CoreError, DomainError, ExitCode, UsageError};
use symphony_core::graph::extract_plan_admission;
use symphony_core::json::{JsonValue, parse_json};
use symphony_core::model::{
    ConcertId, ConcertState, DEFAULT_MAX_IN_FLIGHT_TRAINS, DagContainer, IssueId, Oid,
    ReviewPolicy, TaskaliskDag, TrainLimits, TrainSlug, parse_max_in_flight_trains,
};
use symphony_core::state::{
    ClaimNextInput, FlipTrainInput, InitInput, MarkLandedInput, MergeToTrainInput, RefreshDagInput,
    apply_flip_train, apply_mark_landed, apply_merge_to_train, apply_refresh_dag, init_concert,
    plan_claim_next,
};

const FOUR_TASKS_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "3333333333333333333333333333333333333333333333333333333333333333",
  "source": { "repository": "example/bp", "roots": [] },
  "nodes": [
    { "id": "example/bp#1", "title": "Task 1", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/bp#2", "title": "Task 2", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/bp#3", "title": "Task 3", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 3, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/bp#4", "title": "Task 4", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 4, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["example/bp#1", "example/bp#2", "example/bp#3", "example/bp#4"],
  "critical_path": ["example/bp#1"]
}"#;

const FOUR_TASKS_PLAN_JSONL: &str = r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01COREBP000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"3333333333333333333333333333333333333333333333333333333333333333"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01COREBP000000000000000001","rank":1,"wave":0,"id":"example/bp#1","title":"Task 1","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01COREBP000000000000000001","rank":2,"wave":0,"id":"example/bp#2","title":"Task 2","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000003,"seq":4,"run":"01COREBP000000000000000001","rank":3,"wave":0,"id":"example/bp#3","title":"Task 3","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000004,"seq":5,"run":"01COREBP000000000000000001","rank":4,"wave":0,"id":"example/bp#4","title":"Task 4","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000005,"seq":6,"run":"01COREBP000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
"#;

fn sha1(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 40).collect::<String>()).expect("oid")
}

fn init_bp_concert(cid: &str, train_limits: TrainLimits) -> (DagContainer, ConcertState) {
    let dag = TaskaliskDag::from_json_str(FOUR_TASKS_DAG_JSON).expect("dag");
    let adm = extract_plan_admission(FOUR_TASKS_PLAN_JSONL, &dag, &BTreeMap::new(), None)
        .expect("admission");
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse(cid).expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            train_limits,
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: format!("train/{cid}/a"),
            train_worktree: format!("/tmp/wt/{cid}/train-a"),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init");
    (init.dag_container, init.state)
}

fn board_next(
    dag: &DagContainer,
    state: &ConcertState,
    holder: &str,
    merge_char: char,
    now: &str,
) -> ConcertState {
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
    apply_merge_to_train(
        dag,
        &claimed.state,
        std::slice::from_ref(&claimed.claim),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse(&issue).expect("issue"),
            branch: claimed.claim.branch.clone(),
            merge_sha: sha1(merge_char),
            claim: claimed.claim.clone(),
            train_max: 5,
            now: now.to_owned(),
        },
    )
    .expect("merge-to-train")
    .state
}

#[test]
fn parse_max_in_flight_trains_accepts_positive_ints_and_rejects_invalid() {
    // Oracle: Issue #26 Acceptance 1 — positive integer >= 1; exit 2 on 0 or non-integer.
    assert_eq!(parse_max_in_flight_trains("1"), Ok(1));
    assert_eq!(parse_max_in_flight_trains("2"), Ok(2));
    assert_eq!(parse_max_in_flight_trains("999999999"), Ok(999_999_999));

    for bad in ["", "0", "01", "-1", "+1", "1.5", "abc", "1000000000"] {
        let err = parse_max_in_flight_trains(bad).expect_err("invalid value must fail");
        assert!(matches!(err, UsageError::InvalidMaxInFlightTrains { .. }));
        assert_eq!(CoreError::from(err).exit_code(), ExitCode::Usage);
    }
}

#[test]
fn train_limits_json_defaults_legacy_states_to_one_and_rejects_zero() {
    // Oracle: Issue #26 Edge — legacy state without train_limits defaults to 1.
    assert_eq!(DEFAULT_MAX_IN_FLIGHT_TRAINS, 1);
    let empty_obj = parse_json("{}").expect("json");
    assert_eq!(
        TrainLimits::from_json(&empty_obj)
            .expect("empty object defaults to 1")
            .max_in_flight_trains,
        1
    );

    let zero_obj = parse_json(r#"{"max_in_flight_trains": 0}"#).expect("json");
    assert!(matches!(
        TrainLimits::from_json(&zero_obj),
        Err(UsageError::InvalidPayload { .. })
    ));

    let wrong_type = parse_json("42").expect("json");
    assert!(matches!(
        TrainLimits::from_json(&wrong_type),
        Err(UsageError::InvalidPayload { .. })
    ));

    // Legacy full ConcertState without train_limits decodes cleanly with cap = 1.
    let (_, state) = init_bp_concert("leg1", TrainLimits::default());
    let mut val = state.to_json();
    if let JsonValue::Object(ref mut map) = val {
        map.remove("train_limits");
    }
    let decoded = ConcertState::from_json(&val).expect("legacy concert state decodes");
    assert_eq!(decoded.train_limits, None);
    assert_eq!(decoded.max_in_flight_trains(), 1);
    assert_eq!(decoded.effective_train_limits().max_in_flight_trains, 1);
}

#[test]
fn init_concert_rejects_zero_max_in_flight_trains_with_usage_error() {
    // Oracle: Issue #26 Acceptance 1 — 0 exits 2 even when called via pure symphony-core API.
    let dag = TaskaliskDag::from_json_str(FOUR_TASKS_DAG_JSON).expect("dag");
    let adm = extract_plan_admission(FOUR_TASKS_PLAN_JSONL, &dag, &BTreeMap::new(), None)
        .expect("admission");
    let err = init_concert(
        InitInput {
            concert_id: ConcertId::parse("bad0").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            train_limits: TrainLimits {
                max_in_flight_trains: 0,
                ..TrainLimits::default()
            },
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/bad0/a".to_owned(),
            train_worktree: "/tmp/wt/bad0/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect_err("0 max_in_flight_trains must fail with UsageError");
    assert_eq!(err.exit_code(), ExitCode::Usage);
    assert!(matches!(
        err,
        CoreError::Usage(UsageError::InvalidMaxInFlightTrains { .. })
    ));
}

#[test]
fn apply_flip_train_default_cap_one_refuses_second_in_flight_and_unblocks_after_mark_landed() {
    // Oracle: Issue #26 Golden — cap 1 allows a -> b, refuses b -> c naming a, succeeds after mark-landed a.
    let (dag, state) = init_bp_concert("cap1", TrainLimits::default());
    assert_eq!(state.max_in_flight_trains(), 1);

    let state = board_next(&dag, &state, "w1", '1', "2026-12-29T00:01:00Z");
    let flipped_ab = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect("first flip a -> b succeeds");
    assert_eq!(flipped_ab.state.in_flight_trains.len(), 1);

    let state = board_next(&dag, &flipped_ab.state, "w2", '2', "2026-12-29T00:03:00Z");
    let err = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect_err("second flip b -> c must fail at cap 1");
    assert_eq!(err.exit_code(), ExitCode::Domain);
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::MaxInFlightTrainsReached {
            ref concert_id,
            max_in_flight_trains: 1,
            ref in_flight_trains,
        }) if concert_id == "cap1" && in_flight_trains == &vec!["a".to_owned()]
    ));
    assert!(err.to_string().contains("unlanded train(s): a"));

    let landed = apply_mark_landed(
        &state,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
    )
    .expect("mark-landed a");
    let flipped_bc = apply_flip_train(
        &landed.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect("flip b -> c succeeds after landing a");
    assert_eq!(flipped_bc.new_active_train.slug.as_str(), "c");
}

#[test]
fn apply_flip_train_custom_cap_two_allows_two_refuses_third_and_refresh_dag_preserves_limits() {
    // Oracle: Issue #26 Edge — cap 2 allows 2 unlanded trains, refuses 3rd naming a and b, survives refresh-dag.
    let (dag, state) = init_bp_concert(
        "cap2",
        TrainLimits::default()
            .with_max_in_flight_trains(2)
            .expect("cap 2"),
    );
    assert_eq!(state.max_in_flight_trains(), 2);

    // Verify refresh-dag preserves train_limits.
    let parsed_dag = TaskaliskDag::from_json_str(FOUR_TASKS_DAG_JSON).expect("dag");
    let adm = extract_plan_admission(FOUR_TASKS_PLAN_JSONL, &parsed_dag, &BTreeMap::new(), None)
        .expect("admission");
    let refreshed = apply_refresh_dag(
        &state,
        RefreshDagInput {
            roadmap: None,
            explicit_repo: None,
            sem_capacities_override: BTreeMap::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag: parsed_dag,
            admission: adm,
            now: "2026-12-29T00:00:30Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("refresh-dag");
    assert_eq!(refreshed.state.max_in_flight_trains(), 2);

    let s1 = board_next(&dag, &refreshed.state, "w1", '1', "2026-12-29T00:01:00Z");
    let f1 = apply_flip_train(
        &s1,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect("a -> b");
    let s2 = board_next(&dag, &f1.state, "w2", '2', "2026-12-29T00:03:00Z");
    let f2 = apply_flip_train(
        &s2,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:04:00Z".to_owned(),
        },
    )
    .expect("b -> c");
    let s3 = board_next(&dag, &f2.state, "w3", '3', "2026-12-29T00:05:00Z");

    let err = apply_flip_train(
        &s3,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect_err("c -> d must fail when a and b are both unlanded");
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::MaxInFlightTrainsReached {
            max_in_flight_trains: 2,
            ref in_flight_trains,
            ..
        }) if in_flight_trains == &vec!["a".to_owned(), "b".to_owned()]
    ));
    assert!(err.to_string().contains("unlanded train(s): a, b"));

    let landed = apply_mark_landed(
        &s3,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T00:07:00Z".to_owned(),
        },
    )
    .expect("land a");
    let f3 = apply_flip_train(
        &landed.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:08:00Z".to_owned(),
        },
    )
    .expect("c -> d succeeds once in_flight drops to 1 < 2");
    assert_eq!(f3.new_active_train.slug.as_str(), "d");
}

#[test]
fn apply_flip_train_excludes_already_landed_trains_from_in_flight_backpressure_cap() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXNL — marking active train landed then flipping must not
    // consume an in-flight backpressure slot, and legacy states with landed in_flight_trains
    // entries must not count or report them against max_in_flight_trains.
    let (dag, state) = init_bp_concert("landedbp", TrainLimits::default());
    assert_eq!(state.max_in_flight_trains(), 1);

    // 1. Board #1 on active train a, mark active train a landed directly, then flip a -> b.
    let s1 = board_next(&dag, &state, "w1", '1', "2026-12-29T00:01:00Z");
    let landed_a = apply_mark_landed(
        &s1,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect("mark active train a landed");
    assert!(landed_a.state.active_train.landed_at.is_some());

    let f_ab = apply_flip_train(
        &landed_a.state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:03:00Z".to_owned(),
        },
    )
    .expect("flip landed active train a -> b succeeds");
    assert_eq!(
        f_ab.state.in_flight_trains.len(),
        0,
        "already-landed train a must not be pushed into in_flight_trains"
    );

    // Board #2 on train b and flip b -> c: must succeed with default cap 1!
    let s2 = board_next(&dag, &f_ab.state, "w2", '2', "2026-12-29T00:04:00Z");
    let f_bc = apply_flip_train(
        &s2,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
    )
    .expect("flip b -> c must succeed when a is already landed");
    assert_eq!(f_bc.new_active_train.slug.as_str(), "c");

    // 2. Persisted legacy state that already has a landed train inside in_flight_trains:
    //    must neither block flipping nor appear in the unlanded diagnostic list.
    let mut legacy_state = s2;
    let mut stale_landed_a = landed_a.state.active_train.clone();
    stale_landed_a.flipped_at = Some("2026-12-29T00:03:00Z".to_owned());
    legacy_state.in_flight_trains.push(stale_landed_a);
    let f_legacy = apply_flip_train(
        &legacy_state,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:06:00Z".to_owned(),
        },
    )
    .expect("persisted landed entry in in_flight_trains must not block flip-train");
    assert_eq!(f_legacy.new_active_train.slug.as_str(), "c");

    // Now f_legacy has both stale_landed_a (landed) and b (unlanded) in in_flight_trains.
    // Boarding #3 on c and trying to flip c -> d must fail naming ONLY b (not a).
    let s3 = board_next(&dag, &f_legacy.state, "w3", '3', "2026-12-29T00:07:00Z");
    let err = apply_flip_train(
        &s3,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T00:08:00Z".to_owned(),
        },
    )
    .expect_err("unlanded train b must still enforce cap 1");
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::MaxInFlightTrainsReached {
            max_in_flight_trains: 1,
            ref in_flight_trains,
            ..
        }) if in_flight_trains == &vec!["b".to_owned()]
    ));
}
