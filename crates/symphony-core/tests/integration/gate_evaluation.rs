//! Pure unit tests for `symphony_core::gate`: PR gate snapshot normalization (flat + GraphQL)
//! and deterministic departing-train release gate evaluation.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::BTreeMap;

use symphony_core::gate::{
    DEFAULT_REQUIRED_REVIEWER, PrCiStatus, PrGateSnapshot, evaluate_train_gate,
};
use symphony_core::metadata::SCHEMA_VERSION;
use symphony_core::model::{
    ConcertId, ConcertState, EjectionHold, EjectionHoldStatus, Oid, RepoSlug, ReviewPolicy,
    ReviewVerdict, TrainInfo, TrainIssueRecord, TrainReviewRecord, TrainSlug,
};

const NOW: &str = "2026-12-29T19:05:00Z";
const SHA_1: &str = "1111111111111111111111111111111111111111";
const SHA_2: &str = "2222222222222222222222222222222222222222";

fn sample_state_with_boarded() -> ConcertState {
    let cid = ConcertId::parse("g1").expect("cid");
    let slug = TrainSlug::parse("a").expect("slug");
    let mut train_issues = BTreeMap::new();
    train_issues.insert(
        String::from("a"),
        vec![TrainIssueRecord {
            issue: String::from("example/demo#1"),
            issue_num: 1,
            branch: Some(String::from("symphony/g1/issue-1")),
            merge_sha: Some(SHA_1.to_owned()),
            adopted: None,
            merged_at: NOW.to_owned(),
        }],
    );

    ConcertState {
        schema_version: SCHEMA_VERSION,
        concert_id: cid.clone(),
        roadmap: None,
        execution_repo: Some(RepoSlug::parse("example/demo").expect("repo")),
        sem_capacities: BTreeMap::new(),
        worktrees_dir: String::from("/tmp/wt"),
        remote: None,
        base_branch: String::from("main"),
        verify_cmd: None,
        epoch: 2,
        created_at: NOW.to_owned(),
        updated_at: NOW.to_owned(),
        active_train: TrainInfo {
            branch: slug.branch_name(&cid),
            worktree: String::from("/tmp/wt/g1/train-a"),
            slug,
            base_ref: String::from("main"),
            adopted: false,
            created_at: NOW.to_owned(),
            flipped_at: None,
            landed_at: None,
        },
        in_flight_trains: Vec::new(),
        landed_trains: Vec::new(),
        merged_tasks: vec![String::from("example/demo#1")],
        parked_tasks: BTreeMap::new(),
        ejection_holds: BTreeMap::new(),
        reconciled_tasks: Vec::new(),
        train_issues,
        train_reviews: BTreeMap::new(),
        ejected_tasks: Vec::new(),
        train_limits: None,
        review_policy: None,
    }
}

fn add_review(
    state: &mut ConcertState,
    slug: &str,
    reviewer: &str,
    verdict: ReviewVerdict,
    sha: &str,
) {
    state
        .train_reviews
        .entry(slug.to_owned())
        .or_default()
        .push(TrainReviewRecord {
            reviewer: reviewer.to_owned(),
            verdict,
            sha: Oid::parse(sha).expect("oid"),
            evidence: None,
            recorded_at: NOW.to_owned(),
        });
}

#[test]
fn pr_gate_snapshot_parses_flat_and_graphql_and_rejects_malformed_or_truncated() {
    // Flat schema
    let flat = PrGateSnapshot::from_json_str(&format!(
        r#"{{"head_sha":"{SHA_1}","ci":"passing","unresolved_threads":0,"review_decision":"APPROVED","admin_bypass":false}}"#
    ))
    .expect("valid flat snapshot");
    assert_eq!(flat.head_sha.as_str(), SHA_1);
    assert_eq!(flat.ci_status, PrCiStatus::Passing);
    assert_eq!(flat.unresolved_threads, 0);
    assert!(!flat.changes_requested);
    assert!(!flat.admin_bypass);

    // GraphQL schema
    let gql = PrGateSnapshot::from_json_str(&format!(
        r#"{{
          "data": {{
            "repository": {{
              "pullRequest": {{
                "headRefOid": "{SHA_1}",
                "reviewDecision": "REVIEW_REQUIRED",
                "commits": {{ "nodes": [{{ "commit": {{ "statusCheckRollup": {{ "state": "FAILURE" }} }} }}] }},
                "reviewThreads": {{ "pageInfo": {{ "hasNextPage": false }}, "nodes": [{{ "isResolved": false }}, {{ "isResolved": true }}] }},
                "latestReviews": {{ "pageInfo": {{ "hasNextPage": false }}, "nodes": [{{ "state": "CHANGES_REQUESTED" }}] }}
              }}
            }}
          }}
        }}"#
    ))
    .expect("valid graphql snapshot");
    assert_eq!(gql.head_sha.as_str(), SHA_1);
    assert!(matches!(gql.ci_status, PrCiStatus::Failed(_)));
    assert_eq!(gql.unresolved_threads, 1);
    assert!(gql.changes_requested);

    // Truncated GraphQL threads must fail closed!
    let truncated = PrGateSnapshot::from_json_str(&format!(
        r#"{{
          "data": {{
            "repository": {{
              "pullRequest": {{
                "headRefOid": "{SHA_1}",
                "commits": {{ "nodes": [{{ "commit": {{ "statusCheckRollup": {{ "state": "SUCCESS" }} }} }}] }},
                "reviewThreads": {{ "pageInfo": {{ "hasNextPage": true }}, "nodes": [] }}
              }}
            }}
          }}
        }}"#
    ));
    assert!(truncated.is_err());

    // Missing required flat fields must fail closed!
    assert!(
        PrGateSnapshot::from_json_str(
            r#"{"head_sha":"1111111111111111111111111111111111111111","ci":"passing"}"#
        )
        .is_err()
    );
    assert!(
        PrGateSnapshot::from_json_str(
            r#"{"head_sha":"1111111111111111111111111111111111111111","unresolved_threads":0}"#
        )
        .is_err()
    );
    assert!(PrGateSnapshot::from_json_str(r#"{"head_sha":"1111111111111111111111111111111111111111","ci":"bogus","unresolved_threads":0}"#).is_err());
}

#[test]
fn evaluate_train_gate_passes_when_all_local_and_pr_checks_are_satisfied() {
    let mut state = sample_state_with_boarded();
    add_review(
        &mut state,
        "a",
        DEFAULT_REQUIRED_REVIEWER,
        ReviewVerdict::Ready,
        SHA_1,
    );

    let head = Oid::parse(SHA_1).expect("oid");
    let slug = TrainSlug::parse("a").expect("slug");
    let pr = PrGateSnapshot {
        head_sha: head.clone(),
        ci_status: PrCiStatus::Passing,
        unresolved_threads: 0,
        review_decision: Some(String::from("APPROVED")),
        changes_requested: false,
        admin_bypass: false,
    };

    let report = evaluate_train_gate(&state, &slug, Some(&head), &[], Some(&pr));
    assert!(report.ok);
    assert_eq!(report.refusals.len(), 0);
    assert_eq!(
        report.required_reviewers,
        vec![String::from("baker-street")]
    );
    assert!(report.pr_checked);
}

#[test]
fn evaluate_train_gate_reports_ejection_holds_case_insensitively_and_multi_reviewer_gaps() {
    let mut state = sample_state_with_boarded();
    state.ejection_holds.insert(
        String::from("EXAMPLE/DEMO#1"),
        EjectionHold {
            issue: String::from("EXAMPLE/DEMO#1"),
            status: EjectionHoldStatus::Merged,
            ejected_prerequisites: vec![String::from("example/demo#0")],
            reason: String::from("prereq ejected"),
            ticket_id: String::from("D-001"),
            held_at: NOW.to_owned(),
        },
    );
    add_review(&mut state, "a", "baker-street", ReviewVerdict::Ready, SHA_2);
    add_review(
        &mut state,
        "a",
        "codex",
        ReviewVerdict::ChangesRequired,
        SHA_1,
    );

    let head = Oid::parse(SHA_1).expect("oid");
    let slug = TrainSlug::parse("a").expect("slug");
    let reviewers = vec![
        String::from("baker-street"),
        String::from("codex"),
        String::from("security"),
    ];

    let report = evaluate_train_gate(&state, &slug, Some(&head), &reviewers, None);
    assert!(!report.ok);
    let codes: Vec<&str> = report.refusals.iter().map(|r| r.code.as_str()).collect();
    assert_eq!(
        codes,
        vec![
            "ejection_hold",
            "review_stale",
            "review_not_ready",
            "review_missing",
        ]
    );
}

#[test]
fn evaluate_train_gate_refuses_unknown_landed_and_missing_branch_trains() {
    let mut state = sample_state_with_boarded();
    let head = Oid::parse(SHA_1).expect("oid");

    let unknown = evaluate_train_gate(
        &state,
        &TrainSlug::parse("zzz").expect("z"),
        Some(&head),
        &[],
        None,
    );
    assert!(!unknown.ok);
    assert_eq!(unknown.refusals[0].code, "train_not_found");

    let missing_branch =
        evaluate_train_gate(&state, &TrainSlug::parse("a").expect("a"), None, &[], None);
    assert!(!missing_branch.ok);
    assert_eq!(missing_branch.refusals[0].code, "train_branch_missing");

    let mut landed_train = state.active_train.clone();
    landed_train.landed_at = Some(NOW.to_owned());
    state.landed_trains.push(landed_train);
    let landed = evaluate_train_gate(
        &state,
        &TrainSlug::parse("a").expect("a"),
        Some(&head),
        &[],
        None,
    );
    assert!(!landed.ok);
    assert_eq!(landed.refusals[0].code, "train_already_landed");
}

#[test]
fn evaluate_train_gate_honors_persisted_review_policy_and_unions_cli_reviewers() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXM6 — check-gate must evaluate persisted review_policy
    // first, respect disabled policy, and add CLI --require-reviewer without replacing policy.
    let head = Oid::parse(SHA_1).expect("oid");
    let slug = TrainSlug::parse("a").expect("slug");

    // 1. Policy requires baker-street + codex; only baker-street is READY -> refuses missing codex.
    let mut state_multi = sample_state_with_boarded();
    state_multi.review_policy = Some(
        ReviewPolicy::requiring(vec![String::from("baker-street"), String::from("codex")])
            .expect("policy"),
    );
    add_review(
        &mut state_multi,
        "a",
        "baker-street",
        ReviewVerdict::Ready,
        SHA_1,
    );
    let rep_multi = evaluate_train_gate(&state_multi, &slug, Some(&head), &[], None);
    assert!(!rep_multi.ok);
    assert_eq!(
        rep_multi.required_reviewers,
        vec![String::from("baker-street"), String::from("codex")]
    );
    assert_eq!(rep_multi.refusals.len(), 1);
    assert_eq!(rep_multi.refusals[0].code, "review_missing");
    assert!(rep_multi.refusals[0].message.contains("codex"));

    // 2. Default policy (baker-street); only codex READY; CLI passes codex -> still requires baker-street!
    let mut state_default = sample_state_with_boarded();
    add_review(
        &mut state_default,
        "a",
        "codex",
        ReviewVerdict::Ready,
        SHA_1,
    );
    let rep_union = evaluate_train_gate(
        &state_default,
        &slug,
        Some(&head),
        &[String::from("codex")],
        None,
    );
    assert!(!rep_union.ok);
    assert_eq!(
        rep_union.required_reviewers,
        vec![String::from("baker-street"), String::from("codex")]
    );
    assert_eq!(rep_union.refusals.len(), 1);
    assert_eq!(rep_union.refusals[0].code, "review_missing");
    assert!(rep_union.refusals[0].message.contains("baker-street"));

    // 3. Disabled policy + no reviews + no CLI reviewers -> passes with empty required_reviewers.
    let mut state_disabled = sample_state_with_boarded();
    state_disabled.review_policy = Some(ReviewPolicy::disabled());
    let rep_disabled = evaluate_train_gate(&state_disabled, &slug, Some(&head), &[], None);
    assert!(rep_disabled.ok);
    assert_eq!(rep_disabled.required_reviewers, Vec::<String>::new());
    assert_eq!(rep_disabled.refusals.len(), 0);

    // 4. Disabled policy + explicit CLI reviewer -> requires only that CLI reviewer.
    let rep_disabled_cli = evaluate_train_gate(
        &state_disabled,
        &slug,
        Some(&head),
        &[String::from("codex")],
        None,
    );
    assert!(!rep_disabled_cli.ok);
    assert_eq!(
        rep_disabled_cli.required_reviewers,
        vec![String::from("codex")]
    );
    assert_eq!(rep_disabled_cli.refusals[0].code, "review_missing");
}

#[test]
fn evaluate_train_gate_matches_reviewers_with_exact_case_like_landing_gate() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXND — reviewer identity matching matches ReviewPolicy and
    // validate_mark_landed_review_gate (exact case-sensitive match).
    let mut state = sample_state_with_boarded();
    add_review(&mut state, "a", "BAKER-STREET", ReviewVerdict::Ready, SHA_1);
    let head = Oid::parse(SHA_1).expect("oid");
    let slug = TrainSlug::parse("a").expect("slug");

    let report = evaluate_train_gate(&state, &slug, Some(&head), &[], None);
    assert!(!report.ok);
    assert_eq!(report.refusals.len(), 1);
    assert_eq!(report.refusals[0].code, "review_missing");
    assert!(report.refusals[0].message.contains("baker-street"));
}

#[test]
fn pr_gate_snapshot_rejects_missing_or_non_boolean_graphql_pagination_metadata() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXMo — fail closed unless pageInfo.hasNextPage is boolean false.
    let bad_thread_payloads = [
        // Missing pageInfo on reviewThreads
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"nodes":[]}}}}}}}}}}"#
        ),
        // Missing hasNextPage on reviewThreads.pageInfo
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"pageInfo":{{}},"nodes":[]}}}}}}}}}}"#
        ),
        // Non-boolean hasNextPage ("true") on reviewThreads
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"pageInfo":{{"hasNextPage":"true"}},"nodes":[]}}}}}}}}}}"#
        ),
        // Missing pageInfo on latestReviews
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}},"latestReviews":{{"nodes":[]}}}}}}}}}}"#
        ),
        // Non-boolean hasNextPage on latestReviews
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}},"latestReviews":{{"pageInfo":{{"hasNextPage":"false"}},"nodes":[]}}}}}}}}}}"#
        ),
    ];
    for payload in bad_thread_payloads {
        assert!(
            PrGateSnapshot::from_json_str(&payload).is_err(),
            "must reject incomplete/non-boolean pagination metadata: {payload}"
        );
    }
}

#[test]
fn pr_gate_snapshot_rejects_invalid_or_unknown_graphql_review_nodes() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXMx — fail closed on null/non-object/missing/unknown review state.
    let bad_review_nodes = [
        "[null]",
        "[{}]",
        r#"[{"state": 123}]"#,
        r#"[{"state": ""}]"#,
        r#"[{"state": "UNKNOWN"}]"#,
        r#"[{"state": "CHANGES_REQUESTED"}, {"state": "UNKNOWN"}]"#,
    ];
    for nodes_json in bad_review_nodes {
        let payload = format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}},"latestReviews":{{"pageInfo":{{"hasNextPage":false}},"nodes":{nodes_json}}}}}}}}}}}"#
        );
        assert!(
            PrGateSnapshot::from_json_str(&payload).is_err(),
            "must reject invalid review node payload: {nodes_json}"
        );
    }

    // All 5 recognized GitHub GraphQL PullRequestReviewState values are accepted.
    let valid_payload = format!(
        r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{SHA_1}","commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"SUCCESS"}}}}}}]}},"reviewThreads":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}},"latestReviews":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{{"state":"APPROVED"}},{{"state":"COMMENTED"}},{{"state":"DISMISSED"}},{{"state":"PENDING"}}]}}}}}}}}}}"#
    );
    let snap =
        PrGateSnapshot::from_json_str(&valid_payload).expect("recognized review states pass");
    assert!(!snap.changes_requested);
}
