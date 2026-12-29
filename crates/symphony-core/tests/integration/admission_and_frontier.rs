//! Taskalisk DAG/plan admission ingestion, execution-repo scoping, `.holds`/`.meters`
//! resource admission, dispatch hold filtering, and rolling frontier ranking tests.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    reason = "integration tests assert loudly on admission invariants"
)]

use std::collections::{BTreeMap, BTreeSet};

use symphony_core::error::{CoreError, DomainError, UsageError};
use symphony_core::graph::{
    AdmissionPolicy, DagContainerSpec, FrontierContext, build_admission_from_dag_only,
    build_dag_container, compute_frontier_details, extract_plan_admission, hold_conflicts,
    resolve_execution_repo,
};
use symphony_core::model::{
    ClaimPayload, ConcertId, DagContainer, IssueSelector, MeterRequest, RepoSlug, ReviewPolicy,
    TaskaliskDag, TrainLimits, TrainSlug,
};
use symphony_core::state::{
    ClaimNextInput, InitInput, RefreshDagInput, apply_refresh_dag, init_concert, plan_claim_next,
    resolve_issue_selector,
};

const RESOURCE_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "7777777777777777777777777777777777777777777777777777777777777777",
  "source": { "repository": "example/res", "roots": ["example/res#100"] },
  "nodes": [
    { "id": "example/res#1", "title": "GPU task 1", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#2", "title": "GPU task 2 (exact conflict)", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#3", "title": "GPU subtree task", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 3, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#4", "title": "Docs subtree parent", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 4, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#5", "title": "Docs subtree child", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 5, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#6", "title": "Meter heavy (gpu*2)", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 6, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#7", "title": "Meter light (gpu*1)", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 7, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#8", "title": "Unrelated task", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 8, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#9", "title": "Status blocked hold", "url": null, "state": "open", "status": "blocked", "wave": 0, "rank": 9, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#10", "title": "Lifecycle hold", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 10, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#11", "title": "Downstream GPU task", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#12", "title": "Downstream dispatch-held task", "url": null, "state": "blocked", "status": "blocked", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/res#1", "to": "example/res#11" },
      { "from": "example/res#1", "to": "example/res#12" }
    ],
    "reduced": [
      { "from": "example/res#1", "to": "example/res#11" },
      { "from": "example/res#1", "to": "example/res#12" }
    ]
  },
  "frontier": ["example/res#1","example/res#2","example/res#3","example/res#4","example/res#5","example/res#6","example/res#7","example/res#8","example/res#9","example/res#10"],
  "critical_path": ["example/res#1", "example/res#11"]
}"#;

const RESOURCE_PLAN_JSONL: &str = r#"
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","ok":true,"error_codes":[],"artifact_hash":"7777777777777777777777777777777777777777777777777777777777777777"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":1,"wave":0,"id":"example/res#1","title":"GPU task 1","status":"open","holds":["device/gpu"],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":2,"wave":0,"id":"example/res#2","title":"GPU task 2","status":"open","holds":["device/gpu"],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":3,"wave":0,"id":"example/res#3","title":"GPU subtree","status":"open","holds":["device/gpu/0"],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":4,"wave":0,"id":"example/res#4","title":"Docs parent","status":"open","holds":["docs/"],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":5,"wave":0,"id":"example/res#5","title":"Docs child","status":"open","holds":["docs/plans"],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":6,"wave":0,"id":"example/res#6","title":"Meter heavy","status":"open","holds":[],"meters":[{"name":"gpu","slots":2}]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":7,"wave":0,"id":"example/res#7","title":"Meter light","status":"open","holds":[],"meters":[{"name":"gpu","slots":1}]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":8,"wave":0,"id":"example/res#8","title":"Unrelated","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":9,"wave":0,"id":"example/res#9","title":"Status blocked","status":"blocked","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":10,"wave":0,"id":"example/res#10","title":"Lifecycle hold","status":"open","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"wave":1,"id":"example/res#11","title":"Downstream GPU","status":"open","holds":["device/gpu"],"meters":[]}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"wave":1,"id":"example/res#12","title":"Downstream blocked","status":"blocked","holds":[],"meters":[]}
{"_schema":{"id":"taskalisk.lifecycle_finding","version":"1.0.0"},"rule":"L2","subject":"example/res#10","classification":"violation","withhold_dispatch":true}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[{"id":"example/res#2","reason":"holds conflict with example/res#1"},{"id":"example/res#7","reason":"semaphore gpu full"},{"id":"example/res#9","reason":"status is blocked"}],"semaphores_with_unknown_capacity_treated_as_1":["net"]}
"#;

#[test]
fn taskalisk_plan_admission_enforces_holds_subtrees_meters_and_dispatch_holds() {
    // Oracle: test/test_resource_admission.sh test_issue3_live_taskalisk_planner_holds_subtree_meter_dispatch_holds_and_release
    let dag = TaskaliskDag::from_json_str(RESOURCE_DAG_JSON).expect("valid dag");
    let exec_repo = resolve_execution_repo(&dag, None, None)
        .expect("exec repo")
        .expect("some");
    let mut caps = BTreeMap::new();
    caps.insert("gpu".to_owned(), 2);
    let admission =
        extract_plan_admission(RESOURCE_PLAN_JSONL, &dag, &caps, Some(&exec_repo)).expect("admit");
    assert!(admission.complete);
    assert_eq!(admission.sem_capacities.get("gpu"), Some(&2));
    assert_eq!(admission.sem_capacities.get("net"), Some(&1));

    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("live1").expect("cid"),
            roadmap: Some("example/res#100".to_owned()),
            explicit_repo: None,
            sem_capacities: caps,
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("slug"),
            train_branch: "train/live1/a".to_owned(),
            train_worktree: "/tmp/wt/live1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file+plan".to_owned(),
            receipt: None,
            dag,
            admission,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init");

    let mut state = init.state;
    let mut claims = Vec::new();

    // Sequential claims must select #1 -> #4 -> #6 -> #8, skipping all holds/meter/dispatch holds!
    let expected_order = [
        "example/res#1",
        "example/res#4",
        "example/res#6",
        "example/res#8",
    ];
    for (idx, exp_id) in expected_order.iter().enumerate() {
        let tr = plan_claim_next(
            &init.dag_container,
            &state,
            &claims,
            &[],
            &ClaimNextInput {
                holder: format!("w{idx}"),
                skip_normalized: BTreeSet::new(),
                now: "2026-12-29T00:01:00Z".to_owned(),
            },
        )
        .expect("claim succeeds");
        assert_eq!(tr.selected.id, *exp_id);
        state = tr.state;
        claims.push(tr.claim);
    }

    // 5th claim must fail with actionable reasons naming holds, meter limit, status_blocked, and lifecycle hold.
    let err = plan_claim_next(
        &init.dag_container,
        &state,
        &claims,
        &[],
        &ClaimNextInput {
            holder: "w5".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:02:00Z".to_owned(),
        },
    )
    .expect_err("all remaining tasks withheld");
    let msg = err.to_string();
    assert!(
        msg.contains("holds conflict"),
        "missing holds conflict: {msg}"
    );
    assert!(
        msg.contains("meter gpu capacity exceeded"),
        "missing meter limit: {msg}"
    );
    assert!(
        msg.contains("status_blocked"),
        "missing status_blocked: {msg}"
    );
    assert!(
        msg.contains("lifecycle:L2:violation"),
        "missing lifecycle hold: {msg}"
    );
}

#[test]
fn host_holds_conflict_globally_while_repo_local_holds_stay_scoped() {
    // Oracle: test/test_resource_admission.sh host/ scope check
    assert!(hold_conflicts("x/one", "host/gpu", "x/two", "host/gpu/0"));
    assert!(hold_conflicts("x/one", "docs/", "x/one", "docs/plans"));
    assert!(!hold_conflicts(
        "x/one",
        "device/local",
        "x/two",
        "device/local"
    ));
    assert!(!hold_conflicts("x/one", "host/gpu", "x/one", "device/gpu"));

    let dag_container = DagContainer::from_json_str(
        r#"{
  "dag": {
    "nodes": [
      {"id": "x/one#1", "holds": ["host/gpu", "device/local"]},
      {"id": "x/two#1", "holds": ["host/gpu/0"]},
      {"id": "x/two#2", "holds": ["device/local"]}
    ],
    "edges": {"declared": []}
  }
}"#,
    )
    .expect("dag");
    let claim =
        ClaimPayload::from_json_str(r#"{"issue": "x/one#1", "issue_num": 1}"#).expect("claim");
    let details =
        compute_frontier_details(&dag_container, &FrontierContext::default(), &[claim], &[]);
    let eligible_ids: Vec<&str> = details.eligible.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(eligible_ids, vec!["x/two#2"]);
}

#[test]
fn duplicate_meters_and_refreshed_claim_union_and_unknown_capacity_default_to_1() {
    // Oracle: test/test_resource_admission.sh test_issue3_edge_cases_*
    let dup = DagContainer::from_json_str(
        r#"{
  "dag": {
    "nodes": [{"id": "x/y#1", "holds": [], "meters": ["gpu", "gpu"]}],
    "edges": {"declared": []}
  },
  "admission": {"complete": true, "sem_capacities": {}, "nodes": {}}
}"#,
    )
    .expect("dup dag");
    let dup_det = compute_frontier_details(&dup, &FrontierContext::default(), &[], &[]);
    assert!(dup_det.eligible.is_empty());
    assert_eq!(
        dup_det.withheld[0].reasons[0],
        "meter gpu capacity exceeded (used 0 + need 2 > capacity 1)"
    );

    let union = DagContainer::from_json_str(
        r#"{
  "dag": {
    "nodes": [
      {"id": "x/y#1", "holds": ["device/new"], "meters": [{"name": "gpu", "slots": 2}]},
      {"id": "x/y#2", "holds": ["device/old"]},
      {"id": "x/y#3", "holds": ["device/new"]},
      {"id": "x/y#4", "meters": [{"name": "gpu", "slots": 1}]}
    ],
    "edges": {"declared": []}
  },
  "admission": {"complete": true, "sem_capacities": {"gpu": 2}, "nodes": {}}
}"#,
    )
    .expect("union dag");
    let active_claim = ClaimPayload::from_json_str(
        r#"{"issue": "x/y#1", "issue_num": 1, "holds": ["device/old"], "meters": [{"name": "gpu", "slots": 1}]}"#,
    )
    .expect("claim");
    assert_eq!(
        active_claim.meters,
        vec![MeterRequest {
            name: "gpu".to_owned(),
            slots: 1
        }]
    );
    let det = compute_frontier_details(&union, &FrontierContext::default(), &[active_claim], &[]);
    assert!(det.eligible.is_empty());
    let mut withheld_ids: Vec<&str> = det.withheld.iter().map(|w| w.entry.id.as_str()).collect();
    withheld_ids.sort_unstable();
    assert_eq!(withheld_ids, vec!["x/y#2", "x/y#3", "x/y#4"]);
}

#[test]
fn missing_plan_admission_mismatched_hash_and_legacy_dag_fail_closed() {
    let dag = TaskaliskDag::from_json_str(RESOURCE_DAG_JSON).expect("valid dag");
    let incomplete = build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::Strict);
    assert!(!incomplete.complete);

    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("bare1").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("slug"),
            train_branch: "train/bare1/a".to_owned(),
            train_worktree: "/tmp/wt/bare1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag: dag.clone(),
            admission: incomplete,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init bare succeeds");
    assert!(!init.dag_container.is_admission_complete());

    let err = plan_claim_next(
        &init.dag_container,
        &init.state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:01:00Z".to_owned(),
        },
    )
    .expect_err("must fail closed without plan admission");
    assert!(matches!(
        err,
        CoreError::Domain(DomainError::AdmissionIncomplete { .. })
    ));

    // Legacy DAG container with admission = None must also fail closed!
    let mut legacy_dag_container = init.dag_container;
    legacy_dag_container.admission = None;
    let err_leg = plan_claim_next(
        &legacy_dag_container,
        &init.state,
        &[],
        &[],
        &ClaimNextInput {
            holder: "w1".to_owned(),
            skip_normalized: BTreeSet::new(),
            now: "2026-12-29T00:01:00Z".to_owned(),
        },
    )
    .expect_err("legacy dag missing admission must fail closed");
    assert!(matches!(
        err_leg,
        CoreError::Domain(DomainError::AdmissionIncomplete { .. })
    ));

    // Mismatched artifact_hash fails closed.
    let bad_plan = RESOURCE_PLAN_JSONL.replace(
        "7777777777777777777777777777777777777777777777777777777777777777",
        "9999999999999999999999999999999999999999999999999999999999999999",
    );
    let err_hash = extract_plan_admission(&bad_plan, &dag, &BTreeMap::new(), None)
        .expect_err("mismatched hash");
    assert!(matches!(
        err_hash,
        CoreError::Domain(DomainError::InvalidPlanAdmission { .. })
    ));

    // Missing artifact_hash fails closed (must not match empty == empty).
    let no_hash_plan = r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true}"#;
    let err_no_hash = extract_plan_admission(no_hash_plan, &dag, &BTreeMap::new(), None)
        .expect_err("missing hash");
    assert!(matches!(
        err_no_hash,
        CoreError::Domain(DomainError::InvalidPlanAdmission { .. })
    ));
}

#[test]
fn multi_repo_scope_enforcement_and_ambiguous_numeric_selector_rejection() {
    // Oracle: test/test_repo_scope_and_claims.sh
    let multi_dag = TaskaliskDag::from_json_str(
        r#"{"nodes":[{"id":"x/one#42"},{"id":"x/two#42"}],"edges":{"declared":[]}}"#,
    )
    .expect("valid dag");
    let amb_err = resolve_execution_repo(&multi_dag, None, None).expect_err("ambiguous multi-repo");
    assert!(matches!(
        amb_err,
        CoreError::Usage(UsageError::AmbiguousExecutionScope { .. })
    ));

    // Explicit --repo conflicting with dag.source.repository fails closed (exit 2).
    let scoped_dag = TaskaliskDag::from_json_str(
        r#"{
  "source": {"repository": "x/one"},
  "nodes": [
    {"id": "x/two#42", "state": "open", "status": "open", "wave": 0, "rank": 1},
    {"id": "x/one#42", "state": "blocked", "status": "open", "wave": 1, "rank": null}
  ],
  "edges": {"declared": [{"from": "x/two#42", "to": "x/one#42"}]}
}"#,
    )
    .expect("scoped dag");
    let conflict = resolve_execution_repo(
        &scoped_dag,
        Some(&RepoSlug::parse("x/two").expect("repo")),
        None,
    )
    .expect_err("scope mismatch");
    assert!(matches!(
        conflict,
        CoreError::Usage(UsageError::ExecutionScopeMismatch { .. })
    ));

    // Ambiguous bare numeric selector --issue 42 fails closed (exit 2), while qualified succeeds.
    let adm = build_admission_from_dag_only(
        &scoped_dag,
        &BTreeMap::new(),
        AdmissionPolicy::AllowUnadmitted,
    );
    let cid = ConcertId::parse("sc1").expect("cid");
    let container = build_dag_container(
        &DagContainerSpec {
            concert_id: &cid,
            roadmap: None,
            source_kind: "dag-file",
            receipt: None,
            execution_repo: Some(&RepoSlug::parse("x/one").expect("repo")),
            captured_at: "2026-12-29T00:00:00Z",
        },
        scoped_dag.clone(),
        adm.clone(),
    );

    let sel_err = resolve_issue_selector(
        &container,
        None,
        &[],
        &IssueSelector::parse("42").expect("numeric"),
    )
    .expect_err("ambiguous numeric selector");
    assert!(matches!(sel_err, UsageError::AmbiguousIssueSelector { .. }));

    let qualified = resolve_issue_selector(
        &container,
        None,
        &[],
        &IssueSelector::parse("X/ONE#42").expect("qualified"),
    )
    .expect("qualified resolves");
    assert_eq!(qualified.as_str(), "x/one#42");

    // Foreign open prerequisite x/two#42 is NOT claimable and blocks x/one#42.
    let details = compute_frontier_details(&container, &FrontierContext::default(), &[], &[]);
    assert!(details.eligible.is_empty());

    // refresh-dag attempting to switch execution_repo fails closed (exit 1).
    let init = init_concert(
        InitInput {
            concert_id: cid,
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("slug"),
            train_branch: "train/sc1/a".to_owned(),
            train_worktree: "/tmp/wt/sc1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag: scoped_dag,
            admission: adm,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T00:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init");

    let wrong_repo_dag = TaskaliskDag::from_json_str(
        r#"{"source":{"repository":"x/two"},"nodes":[{"id":"x/two#42"}],"edges":{"declared":[]}}"#,
    )
    .expect("wrong dag");
    let wrong_adm = build_admission_from_dag_only(
        &wrong_repo_dag,
        &BTreeMap::new(),
        AdmissionPolicy::AllowUnadmitted,
    );
    let ref_err = apply_refresh_dag(
        &init.state,
        RefreshDagInput {
            roadmap: None,
            explicit_repo: None,
            sem_capacities_override: BTreeMap::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag: wrong_repo_dag,
            admission: wrong_adm,
            now: "2026-12-29T00:05:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect_err("refresh cannot change execution_repo");
    assert!(matches!(
        ref_err,
        CoreError::Domain(DomainError::ExecutionRepoChanged { .. })
    ));
}

#[test]
fn extract_plan_admission_rejects_malformed_holds_field() {
    // Oracle: PR #29 review — malformed plan `holds` (non-array or non-string element) must fail closed.
    let dag_json = r#"{
      "artifact_hash": "1111111111111111111111111111111111111111111111111111111111111111",
      "source": { "repository": "example/demo" },
      "nodes": [
        { "id": "example/demo#1", "title": "GPU task", "state": "open", "status": "open", "wave": 0, "rank": 1 }
      ],
      "edges": { "declared": [] }
    }"#;
    let dag = TaskaliskDag::from_json_str(dag_json).expect("valid dag");
    let repo = RepoSlug::parse("example/demo").expect("repo");

    let string_holds_plan = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"id":"example/demo#1","status":"open","holds":"host/gpu","meters":[]}"#,
        "\n"
    );
    let err = extract_plan_admission(string_holds_plan, &dag, &BTreeMap::new(), Some(&repo))
        .expect_err("non-array holds must fail closed");
    assert!(
        matches!(err, CoreError::Usage(UsageError::InvalidPayload { .. })),
        "expected UsageError::InvalidPayload, got {err:?}"
    );

    let non_string_elem_plan = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/demo#1","status":"open","holds":["host/gpu",123],"meters":[]}"#,
        "\n"
    );
    let err_elem =
        extract_plan_admission(non_string_elem_plan, &dag, &BTreeMap::new(), Some(&repo))
            .expect_err("non-string holds element must fail closed");
    assert!(
        matches!(
            err_elem,
            CoreError::Usage(UsageError::InvalidPayload { .. })
        ),
        "expected UsageError::InvalidPayload, got {err_elem:?}"
    );

    // Absent and null holds continue to parse as empty holds.
    let null_holds_plan = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"id":"example/demo#1","status":"open","holds":null,"meters":[]}"#,
        "\n"
    );
    let ok_null = extract_plan_admission(null_holds_plan, &dag, &BTreeMap::new(), Some(&repo))
        .expect("null holds must be accepted");
    assert!(ok_null.nodes["example/demo#1"].holds.is_empty());

    let absent_holds_plan = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"id":"example/demo#1","status":"open","meters":[]}"#,
        "\n"
    );
    let ok_absent = extract_plan_admission(absent_holds_plan, &dag, &BTreeMap::new(), Some(&repo))
        .expect("absent holds must be accepted");
    assert!(ok_absent.nodes["example/demo#1"].holds.is_empty());
}
