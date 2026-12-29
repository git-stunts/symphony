//! Unit/integration tests for pure `explain_inadmissible` rules, priority ordering,
//! multi-violation aggregation, and `ClaimViolation` JSON serialization.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "integration tests assert loudly on admissibility rules"
)]

use std::collections::BTreeMap;

use symphony_core::graph::{
    AdmissionPolicy, ClaimViolation, ClaimViolationRule, FrontierContext, InadmissibleQuery,
    build_admission_from_dag_only, compute_frontier_details, explain_inadmissible,
};
use symphony_core::json::JsonValue;
use symphony_core::model::{
    ClaimPayload, ConcertId, DagContainer, DiscoveryKind, EjectionHold, EjectionHoldStatus,
    MeterRequest, ParkedTask, ReviewPolicy, TaskaliskDag, TrainLimits, TrainSlug,
};
use symphony_core::state::{InitInput, init_concert};

const EXPLAIN_DAG_JSON: &str = r#"{
  "source": { "repository": "example/sel", "roots": [] },
  "nodes": [
    { "id": "example/sel#1", "title": "Top rank", "state": "open", "status": "open", "rank": 1, "holds": [] },
    { "id": "example/sel#2", "title": "Waits for top", "state": "blocked", "status": "open", "holds": [] },
    { "id": "example/sel#3", "title": "Second rank", "state": "open", "status": "open", "rank": 2, "holds": [] },
    { "id": "example/sel#4", "title": "Finished", "state": "done" },
    { "id": "example/sel#5", "title": "GPU one", "state": "open", "status": "open", "rank": 3, "holds": ["device/gpu"] },
    { "id": "example/sel#6", "title": "GPU two", "state": "open", "status": "open", "rank": 4, "holds": ["device/gpu"] },
    { "id": "example/sel#7", "title": "Withheld", "state": "open", "status": "blocked", "rank": 5, "holds": [] },
    { "id": "example/sel#8", "title": "Runner one", "state": "open", "status": "open", "rank": 6, "meters": ["runner"] },
    { "id": "example/sel#9", "title": "Runner two", "state": "open", "status": "open", "rank": 7, "meters": ["runner"] },
    { "id": "example/sel#10", "title": "Opaque node", "state": "open", "status": "open", "opaque": true, "holds": [] },
    { "id": "example/sel#11", "title": "Untrusted node", "state": "open", "status": "open", "untrusted": true, "holds": [] },
    { "id": "example/other#3", "title": "Foreign", "state": "open", "status": "open", "holds": [] }
  ],
  "edges": { "declared": [{ "from": "example/sel#1", "to": "example/sel#2" }] }
}"#;

fn build_fixture() -> (DagContainer, symphony_core::model::ConcertState) {
    let dag = TaskaliskDag::from_json_str(EXPLAIN_DAG_JSON).expect("valid dag");
    let admission = build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::Strict);
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("sel1").unwrap(),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").unwrap(),
            train_branch: "train/sel1/a".to_owned(),
            train_worktree: "/tmp/wt/sel1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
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
    .expect("init concert");
    (init.dag_container, init.state)
}

fn make_claim(issue: &str, holder: &str, concert_id: &str) -> ClaimPayload {
    ClaimPayload {
        schema_version: 2,
        issue: issue.to_owned(),
        issue_num: 1,
        title: "Task".to_owned(),
        concert_id: concert_id.to_owned(),
        holder: holder.to_owned(),
        claim_ref: None,
        branch: "symphony/sel1/example/sel/issue-1".to_owned(),
        worktree: "/tmp/wt/sel1/example--sel--issue-1".to_owned(),
        holds: Vec::new(),
        meters: Vec::new(),
        claimed_at: "2026-12-29T00:00:00Z".to_owned(),
        base_train: "train/sel1/a".to_owned(),
    }
}

#[test]
fn explain_inadmissible_covers_all_static_and_dynamic_rules() {
    // Oracle: commit 002e959 explain_inadmissible_json rule names & details.
    let (dag, mut state) = build_fixture();

    let mut claim_5 = make_claim("example/sel#5", "w-gpu", "sel1");
    claim_5.holds = vec!["device/gpu".to_owned()];

    let mut claim_8 = make_claim("example/sel#8", "w-run", "sel1");
    claim_8.meters = vec![MeterRequest {
        name: "runner".to_owned(),
        slots: 1,
    }];

    let claim_1 = make_claim("example/sel#1", "w1", "sel1");
    let claims = vec![claim_1, claim_5, claim_8];

    state.parked_tasks.insert(
        "example/sel#3".to_owned(),
        ParkedTask {
            issue: "example/sel#3".to_owned(),
            issue_num: 3,
            kind: DiscoveryKind::Blocked,
            reason: "waiting on spec".to_owned(),
            branch: None,
            worktree: None,
            ticket_id: "D-001".to_owned(),
            parked_at: "2026-12-29T00:00:00Z".to_owned(),
        },
    );

    let other_merged = vec!["example/sel#99-other".to_owned()];
    let details = compute_frontier_details(
        &dag,
        &FrontierContext::from_state(&state),
        &claims,
        &other_merged,
    );
    let query = InadmissibleQuery {
        dag_container: &dag,
        state: &state,
        all_claims: &claims,
        other_concerts_merged: &other_merged,
        details: &details,
    };

    // 1. unknown-issue
    let v = explain_inadmissible(&query, "example/sel#99");
    assert_eq!(v[0].rule, ClaimViolationRule::UnknownIssue);
    assert_eq!(v[0].rule.as_str(), "unknown-issue");
    assert!(v[0].detail.contains("example/sel#99"));

    // 2. already-claimed
    let v = explain_inadmissible(&query, "Example/SEL#1");
    assert_eq!(v[0].rule, ClaimViolationRule::AlreadyClaimed);
    assert!(v[0].detail.contains("w1"));
    assert!(v[0].detail.contains("sel1"));

    // 3. parked
    let v = explain_inadmissible(&query, "example/sel#3");
    assert_eq!(v[0].rule, ClaimViolationRule::Parked);
    assert!(v[0].detail.contains("D-001"));
    assert!(v[0].detail.contains("waiting on spec"));

    // 4. done
    let v = explain_inadmissible(&query, "example/sel#4");
    assert_eq!(v[0].rule, ClaimViolationRule::Done);
    assert!(v[0].detail.contains("example/sel#4"));

    // 5. opaque
    let v = explain_inadmissible(&query, "example/sel#10");
    assert_eq!(v[0].rule, ClaimViolationRule::Opaque);
    assert!(v[0].detail.contains("opaque"));

    // 6. untrusted
    let v = explain_inadmissible(&query, "example/sel#11");
    assert_eq!(v[0].rule, ClaimViolationRule::Untrusted);
    assert!(v[0].detail.contains("untrusted"));

    // 7. execution-scope
    let v = explain_inadmissible(&query, "example/other#3");
    assert_eq!(v[0].rule, ClaimViolationRule::ExecutionScope);
    assert!(v[0].detail.contains("example/sel"));

    // 8. prerequisites
    let v = explain_inadmissible(&query, "example/sel#2");
    assert_eq!(v[0].rule, ClaimViolationRule::Prerequisites);
    assert!(v[0].detail.contains("example/sel#1"));

    // 9. dispatch-hold
    let v = explain_inadmissible(&query, "example/sel#7");
    assert_eq!(v[0].rule, ClaimViolationRule::DispatchHold);
    assert!(v[0].detail.contains("status_blocked"));

    // 10. holds-conflict
    let v = explain_inadmissible(&query, "example/sel#6");
    assert_eq!(v[0].rule, ClaimViolationRule::HoldsConflict);
    assert!(v[0].detail.contains("device/gpu"));

    // 11. meter-capacity
    let v = explain_inadmissible(&query, "example/sel#9");
    assert_eq!(v[0].rule, ClaimViolationRule::MeterCapacity);
    assert!(v[0].detail.contains("runner"));
}

#[test]
fn explain_inadmissible_orders_ejection_hold_before_already_boarded_and_prerequisites() {
    // Oracle: commit 002e959 — when #2 is boarded, its prerequisite #1 is ejected,
    // and #2 receives an ejection hold, ejection-hold is the primary rule followed by
    // already-boarded and prerequisites (without duplicate ejection-hold from withheld).
    let (dag, mut state) = build_fixture();
    state.merged_tasks.push("example/sel#2".to_owned());
    state.ejection_holds.insert(
        "example/sel#2".to_owned(),
        EjectionHold {
            issue: "example/sel#2".to_owned(),
            ejected_prerequisites: vec!["example/sel#1".to_owned()],
            status: EjectionHoldStatus::Merged,
            reason: "upstream #1 broken".to_owned(),
            ticket_id: "D-001".to_owned(),
            held_at: "2026-12-29T00:00:00Z".to_owned(),
        },
    );

    let details = compute_frontier_details(&dag, &FrontierContext::from_state(&state), &[], &[]);
    let query = InadmissibleQuery {
        dag_container: &dag,
        state: &state,
        all_claims: &[],
        other_concerts_merged: &[],
        details: &details,
    };

    let violations = explain_inadmissible(&query, "example/sel#2");
    let rules: Vec<ClaimViolationRule> = violations.iter().map(|v| v.rule).collect();
    assert_eq!(
        rules,
        vec![
            ClaimViolationRule::EjectionHold,
            ClaimViolationRule::AlreadyBoarded,
            ClaimViolationRule::Prerequisites,
        ]
    );
    assert!(violations[0].detail.contains("upstream #1 broken"));
    assert!(violations[1].detail.contains("this concert"));
    assert!(violations[2].detail.contains("example/sel#1"));
}

#[test]
fn explain_inadmissible_reports_already_boarded_in_another_concert_and_fallback_not_on_frontier() {
    let (dag, state) = build_fixture();
    let other_merged = vec!["example/sel#3".to_owned()];
    let details = compute_frontier_details(
        &dag,
        &FrontierContext::from_state(&state),
        &[],
        &other_merged,
    );
    let query = InadmissibleQuery {
        dag_container: &dag,
        state: &state,
        all_claims: &[],
        other_concerts_merged: &other_merged,
        details: &details,
    };

    let v = explain_inadmissible(&query, "example/sel#3");
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rule, ClaimViolationRule::AlreadyBoarded);
    assert!(v[0].detail.contains("another concert"));

    // An otherwise eligible node queried against explain_inadmissible falls back to not-on-frontier.
    let fallback = explain_inadmissible(&query, "example/sel#1");
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].rule, ClaimViolationRule::NotOnFrontier);
    assert_eq!(fallback[0].rule.as_str(), "not-on-frontier");
    assert!(fallback[0].detail.contains("example/sel#1"));

    // JSON wire shape matches { "rule": "...", "detail": "..." }.
    let json = ClaimViolation {
        rule: ClaimViolationRule::ClaimContention,
        detail: "retry".to_owned(),
    }
    .to_json();
    assert_eq!(
        json.get("rule").and_then(JsonValue::as_str),
        Some("claim-contention")
    );
    assert_eq!(
        json.get("detail").and_then(JsonValue::as_str),
        Some("retry")
    );
}

#[test]
fn explain_inadmissible_reports_dispatch_and_resource_blockers_alongside_unmet_prerequisites() {
    // Oracle: PR #31 CodeRabbit finding PRRT_kwDOWkppNc7KM_hD — a node skipped from the
    // ready-only withheld list due to unmet prerequisites must still report its own
    // dispatch-hold, holds-conflict, and meter-capacity violations alongside prerequisites,
    // while ready-only details.withheld remains unchanged and already-claimed nodes do not
    // report self-conflicts.
    let dag_json = r#"{
      "source": { "repository": "example/sel", "roots": [] },
      "nodes": [
        { "id": "example/sel#1", "title": "Prereq", "state": "open", "status": "open", "rank": 1, "holds": [] },
        { "id": "example/sel#2", "title": "Blocked dependent", "state": "blocked", "status": "blocked", "holds": ["device/gpu"], "meters": ["runner"] },
        { "id": "example/sel#5", "title": "GPU holder", "state": "open", "status": "open", "rank": 2, "holds": ["device/gpu"], "meters": ["runner"] }
      ],
      "edges": { "declared": [{ "from": "example/sel#1", "to": "example/sel#2" }] }
    }"#;
    let dag = TaskaliskDag::from_json_str(dag_json).expect("valid dag");
    let admission = build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::Strict);
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("sel2").unwrap(),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").unwrap(),
            train_branch: "train/sel2/a".to_owned(),
            train_worktree: "/tmp/wt/sel2/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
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

    let mut claim_5 = make_claim("example/sel#5", "w-gpu", "sel2");
    claim_5.holds = vec!["device/gpu".to_owned()];
    claim_5.meters = vec![MeterRequest {
        name: "runner".to_owned(),
        slots: 1,
    }];
    let claims = vec![claim_5];
    let details = compute_frontier_details(
        &init.dag_container,
        &FrontierContext::from_state(&init.state),
        &claims,
        &[],
    );
    // Ready-only withheld semantics preserved: #2 has unmet prereq #1 so it is not in withheld.
    assert!(
        details
            .withheld
            .iter()
            .all(|w| w.entry.id != "example/sel#2")
    );

    let query = InadmissibleQuery {
        dag_container: &init.dag_container,
        state: &init.state,
        all_claims: &claims,
        other_concerts_merged: &[],
        details: &details,
    };
    let violations = explain_inadmissible(&query, "example/sel#2");
    let rules: Vec<ClaimViolationRule> = violations.iter().map(|v| v.rule).collect();
    assert_eq!(
        rules,
        vec![
            ClaimViolationRule::Prerequisites,
            ClaimViolationRule::DispatchHold,
            ClaimViolationRule::HoldsConflict,
            ClaimViolationRule::MeterCapacity,
        ]
    );

    // Already-claimed node #5 must NOT report a false self-conflict against its own claim.
    let self_violations = explain_inadmissible(&query, "example/sel#5");
    let self_rules: Vec<ClaimViolationRule> = self_violations.iter().map(|v| v.rule).collect();
    assert_eq!(self_rules, vec![ClaimViolationRule::AlreadyClaimed]);
}

#[test]
fn explain_inadmissible_preserves_dag_dispatch_hold_prefixed_with_ejection_hold_when_no_state_hold()
{
    // Oracle: PR #31 CodeRabbit finding PRRT_kwDOWkppNc7KM_hN — a DAG node carrying a custom
    // dispatch_holds tag starting with "ejection_hold:" with no matching state.ejection_holds
    // entry must be reported as dispatch-hold rather than dropped into not-on-frontier.
    let dag_json = r#"{
      "source": { "repository": "example/sel", "roots": [] },
      "nodes": [
        { "id": "example/sel#1", "title": "Custom tag", "state": "open", "status": "open", "rank": 1, "holds": [], "dispatch_holds": ["ejection_hold:waiting"] }
      ],
      "edges": { "declared": [] }
    }"#;
    let dag = TaskaliskDag::from_json_str(dag_json).expect("valid dag");
    let admission = build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::Strict);
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("sel3").unwrap(),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").unwrap(),
            train_branch: "train/sel3/a".to_owned(),
            train_worktree: "/tmp/wt/sel3/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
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

    let details = compute_frontier_details(
        &init.dag_container,
        &FrontierContext::from_state(&init.state),
        &[],
        &[],
    );
    let query = InadmissibleQuery {
        dag_container: &init.dag_container,
        state: &init.state,
        all_claims: &[],
        other_concerts_merged: &[],
        details: &details,
    };
    let violations = explain_inadmissible(&query, "example/sel#1");
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].rule, ClaimViolationRule::DispatchHold);
    assert_eq!(violations[0].detail, "dispatch hold: ejection_hold:waiting");
}
