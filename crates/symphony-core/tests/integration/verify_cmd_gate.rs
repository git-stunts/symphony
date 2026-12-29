//! Unit tests for pure `verify_cmd` concert state serialization and tip-evidence validation
//! in `symphony-core`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::BTreeMap;

use symphony_core::error::DomainError;
use symphony_core::metadata::SCHEMA_VERSION;
use symphony_core::model::{ConcertId, ConcertState, IssueId, Oid, RepoSlug, TrainInfo, TrainSlug};
use symphony_core::state::{VerifiedTipEvidence, validate_verified_tip};

const NOW: &str = "2026-12-29T18:35:00Z";
const SHA_A: &str = "1111111111111111111111111111111111111111";
const SHA_B: &str = "2222222222222222222222222222222222222222";

fn state_with_verify_cmd(verify_cmd: Option<&str>) -> ConcertState {
    let cid = ConcertId::parse("v1").expect("cid");
    let slug = TrainSlug::parse("a").expect("slug");
    let mut train_issues = BTreeMap::new();
    train_issues.insert(String::from("a"), Vec::new());

    ConcertState {
        schema_version: SCHEMA_VERSION,
        concert_id: cid.clone(),
        roadmap: None,
        execution_repo: Some(RepoSlug::parse("example/demo").expect("repo")),
        sem_capacities: BTreeMap::new(),
        worktrees_dir: String::from("/tmp/wt"),
        remote: None,
        base_branch: String::from("main"),
        verify_cmd: verify_cmd.map(str::to_owned),
        epoch: 1,
        created_at: NOW.to_owned(),
        updated_at: NOW.to_owned(),
        active_train: TrainInfo {
            branch: slug.branch_name(&cid),
            worktree: String::from("/tmp/wt/v1/train-a"),
            slug,
            base_ref: String::from("main"),
            adopted: false,
            created_at: NOW.to_owned(),
            flipped_at: None,
            landed_at: None,
        },
        in_flight_trains: Vec::new(),
        landed_trains: Vec::new(),
        merged_tasks: Vec::new(),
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

#[test]
fn concert_state_verify_cmd_round_trips_and_decodes_explicit_null_or_absent() {
    // Oracle: Issue #14 Contracts touched — optional verify_cmd string is backward-compatible.
    let with_cmd = state_with_verify_cmd(Some("cargo test --offline"));
    let json_with = with_cmd.to_json_pretty();
    assert!(json_with.contains("\"verify_cmd\": \"cargo test --offline\""));
    let decoded_with = ConcertState::from_json_str(&json_with).expect("decode with verify_cmd");
    assert_eq!(
        decoded_with.verify_cmd.as_deref(),
        Some("cargo test --offline")
    );

    let without_cmd = state_with_verify_cmd(None);
    let json_without = without_cmd.to_json_pretty();
    assert!(!json_without.contains("verify_cmd"));
    let decoded_without = ConcertState::from_json_str(&json_without).expect("decode absent");
    assert_eq!(decoded_without.verify_cmd, None);

    // Explicit null must also decode cleanly to None.
    let with_null = json_without.replacen(
        "\"base_branch\": \"main\",",
        "\"base_branch\": \"main\",\n  \"verify_cmd\": null,",
        1,
    );
    let decoded_null = ConcertState::from_json_str(&with_null).expect("decode null");
    assert_eq!(decoded_null.verify_cmd, None);
}

#[test]
fn validate_verified_tip_is_noop_when_verify_cmd_not_configured() {
    let state = state_with_verify_cmd(None);
    let issue = IssueId::parse("example/demo#1").expect("issue");
    let tip = Oid::parse(SHA_A).expect("oid");
    assert!(validate_verified_tip(&state, &issue, "symphony/v1/issue-1", &tip, None).is_ok());
}

#[test]
fn validate_verified_tip_accepts_matching_evidence_and_rejects_missing_or_moved_tip() {
    let state = state_with_verify_cmd(Some("test -f ok.txt"));
    let issue = IssueId::parse("example/demo#1").expect("issue");
    let other_issue = IssueId::parse("example/demo#2").expect("issue2");
    let tip_a = Oid::parse(SHA_A).expect("oid a");
    let tip_b = Oid::parse(SHA_B).expect("oid b");

    let ev = VerifiedTipEvidence {
        issue: issue.clone(),
        branch: String::from("symphony/v1/issue-1"),
        tip_sha: tip_a.clone(),
        verify_cmd: String::from("test -f ok.txt"),
    };

    // Exact match passes.
    assert!(
        validate_verified_tip(&state, &issue, "symphony/v1/issue-1", &tip_a, Some(&ev)).is_ok()
    );

    // Missing evidence fails closed.
    let missing =
        validate_verified_tip(&state, &issue, "symphony/v1/issue-1", &tip_a, None).unwrap_err();
    assert!(matches!(missing, DomainError::VerifyTipMismatch { .. }));

    // Moved tip fails closed naming both SHAs.
    let moved = validate_verified_tip(&state, &issue, "symphony/v1/issue-1", &tip_b, Some(&ev))
        .unwrap_err();
    assert!(matches!(moved, DomainError::VerifyTipMismatch { .. }));
    let rendered = moved.to_string();
    assert!(
        rendered.contains(SHA_A) && rendered.contains(SHA_B),
        "rendered: {rendered}"
    );

    // Branch or issue mismatch fails closed.
    let wrong_branch =
        validate_verified_tip(&state, &issue, "symphony/v1/other", &tip_a, Some(&ev)).unwrap_err();
    assert!(matches!(
        wrong_branch,
        DomainError::VerifyTipMismatch { .. }
    ));
    let wrong_issue = validate_verified_tip(
        &state,
        &other_issue,
        "symphony/v1/issue-1",
        &tip_a,
        Some(&ev),
    )
    .unwrap_err();
    assert!(matches!(wrong_issue, DomainError::VerifyTipMismatch { .. }));
}
