//! Pure domain unit tests for Issue #16: `ReviewPolicy` parsing/serialization,
//! fail-closed legacy defaults, and `validate_mark_landed_review_gate` enforcement.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "unit tests fail loudly on review gate contract violations"
)]

use std::collections::BTreeMap;

use symphony_core::error::{DomainError, UsageError};
use symphony_core::graph::{AdmissionPolicy, build_admission_from_dag_only};
use symphony_core::json::parse_json;
use symphony_core::model::{
    ConcertId, ConcertState, DEFAULT_REQUIRED_REVIEWER, Oid, ReviewPolicy, ReviewVerdict,
    TaskaliskDag, TrainLimits, TrainReviewRecord, TrainSlug,
};
use symphony_core::state::{InitInput, init_concert, validate_mark_landed_review_gate};

fn sha1(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 40).collect::<String>()).expect("sha1")
}

fn sha256(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 64).collect::<String>()).expect("sha256")
}

fn make_state(policy: Option<ReviewPolicy>) -> ConcertState {
    let dag = TaskaliskDag::from_json_str(
        r#"{"source":{"repository":"example/rg"},"nodes":[{"id":"example/rg#1","state":"open","status":"open","wave":0,"rank":1}],"edges":{"declared":[]}}"#,
    )
    .expect("dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let mut state = init_concert(
        InitInput {
            concert_id: ConcertId::parse("rgc").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/rgc/a".to_owned(),
            train_worktree: "/tmp/wt/rgc/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            train_limits: TrainLimits::default(),
            review_policy: policy.clone().unwrap_or_default(),
            now: "2026-12-29T18:30:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init")
    .state;
    state.review_policy = policy;
    state
}

fn review(reviewer: &str, verdict: ReviewVerdict, sha: Oid) -> TrainReviewRecord {
    TrainReviewRecord {
        reviewer: reviewer.to_owned(),
        verdict,
        sha,
        evidence: None,
        recorded_at: "2026-12-29T18:31:00Z".to_owned(),
    }
}

#[test]
fn review_policy_defaults_deduplicates_round_trips_and_rejects_invalid() {
    let def = ReviewPolicy::default();
    assert!(def.enabled);
    assert_eq!(def.required_reviewers, vec![DEFAULT_REQUIRED_REVIEWER]);
    assert_eq!(
        ReviewPolicy::from_json(&def.to_json()).expect("round-trip"),
        def
    );

    let off = ReviewPolicy::disabled();
    assert!(!off.enabled);
    assert_eq!(off.required_reviewers, Vec::<String>::new());
    assert_eq!(
        ReviewPolicy::from_json(&off.to_json()).expect("round-trip off"),
        off
    );

    let multi = ReviewPolicy::requiring(vec![
        "baker-street".to_owned(),
        " codex ".to_owned(),
        "baker-street".to_owned(),
    ])
    .expect("multi");
    assert_eq!(multi.required_reviewers, vec!["baker-street", "codex"]);
    assert_eq!(
        ReviewPolicy::from_json(&multi.to_json()).expect("round-trip multi"),
        multi
    );

    assert!(matches!(
        ReviewPolicy::requiring(Vec::new()),
        Err(UsageError::InvalidReviewPolicy { .. })
    ));
    assert!(matches!(
        ReviewPolicy::requiring(vec!["  ".to_owned()]),
        Err(UsageError::InvalidReviewPolicy { .. })
    ));
    assert!(matches!(
        ReviewPolicy::requiring(vec!["-flag".to_owned()]),
        Err(UsageError::InvalidReviewPolicy { .. })
    ));

    // Enabled policy with empty required_reviewers JSON fails closed.
    let bad = parse_json(r#"{"enabled": true, "required_reviewers": []}"#).expect("json");
    assert!(ReviewPolicy::from_json(&bad).is_err());

    // Enabled policy omitting required_reviewers defaults to baker-street.
    let minimal = parse_json(r#"{"enabled": true}"#).expect("json");
    assert_eq!(
        ReviewPolicy::from_json(&minimal).expect("minimal"),
        ReviewPolicy::default()
    );
}

#[test]
fn validate_mark_landed_review_gate_enforces_missing_stale_non_ready_and_superseded_verdicts() {
    let tip1 = sha1('a');
    let tip2 = sha1('b');
    let mut state = make_state(Some(ReviewPolicy::default()));
    let train = state.active_train.clone();

    // Missing train branch tip -> fails closed.
    let err_no_tip = validate_mark_landed_review_gate(&state, &train.slug, &train.branch, None)
        .expect_err("missing tip");
    assert!(matches!(
        err_no_tip,
        DomainError::ReviewGateFailed(ref f) if f.tip_sha.is_none()
    ));

    // Missing attestation -> fails closed naming baker-street and recovery command.
    let err_missing =
        validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip1))
            .expect_err("missing review");
    let msg_missing = err_missing.to_string();
    assert!(msg_missing.contains("baker-street"));
    assert!(msg_missing.contains("record-review"));
    assert!(msg_missing.contains(tip1.as_str()));

    // Non-READY verdict -> fails closed.
    state.train_reviews.insert(
        "a".to_owned(),
        vec![review(
            "baker-street",
            ReviewVerdict::ChangesRequired,
            tip1.clone(),
        )],
    );
    let err_cr = validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip1))
        .expect_err("non-ready");
    assert!(err_cr.to_string().contains("CHANGES_REQUIRED"));

    // Matching READY verdict -> succeeds!
    state.train_reviews.get_mut("a").unwrap().push(review(
        "baker-street",
        ReviewVerdict::Ready,
        tip1.clone(),
    ));
    assert!(
        validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip1)).is_ok()
    );

    // Train advances to tip2 -> previous READY at tip1 is now stale -> fails closed!
    let err_stale =
        validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip2))
            .expect_err("stale");
    assert!(err_stale.to_string().contains("stale"));

    // READY superseded by BLOCKED on same tip1 -> latest verdict wins -> fails closed!
    state.train_reviews.get_mut("a").unwrap().push(review(
        "baker-street",
        ReviewVerdict::Blocked,
        tip1.clone(),
    ));
    let err_sup = validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip1))
        .expect_err("superseded");
    assert!(err_sup.to_string().contains("BLOCKED"));
}

#[test]
fn validate_mark_landed_review_gate_handles_multiple_reviewers_opt_out_legacy_and_sha256() {
    let tip = sha256('7');
    let multi = ReviewPolicy::requiring(vec!["baker-street".to_owned(), "codex".to_owned()])
        .expect("multi");
    let mut state = make_state(Some(multi));
    let train = state.active_train.clone();

    // Only baker-street READY -> fails reporting codex.
    state.train_reviews.insert(
        "a".to_owned(),
        vec![review("baker-street", ReviewVerdict::Ready, tip.clone())],
    );
    let err_one = validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip))
        .expect_err("missing codex");
    assert!(err_one.to_string().contains("codex"));
    assert!(!err_one.to_string().contains("baker-street"));

    // Both READY at SHA-256 tip -> succeeds!
    state.train_reviews.get_mut("a").unwrap().push(review(
        "codex",
        ReviewVerdict::Ready,
        tip.clone(),
    ));
    assert!(
        validate_mark_landed_review_gate(&state, &train.slug, &train.branch, Some(&tip)).is_ok()
    );

    // Disabled policy allows unreviewed even with missing tip.
    let disabled_state = make_state(Some(ReviewPolicy::disabled()));
    assert!(
        validate_mark_landed_review_gate(
            &disabled_state,
            &disabled_state.active_train.slug,
            &disabled_state.active_train.branch,
            None,
        )
        .is_ok()
    );

    // Legacy state with review_policy = None fails closed to baker-street.
    let legacy_state = make_state(None);
    assert_eq!(
        legacy_state.effective_review_policy(),
        ReviewPolicy::default()
    );
    assert!(matches!(
        validate_mark_landed_review_gate(
            &legacy_state,
            &legacy_state.active_train.slug,
            &legacy_state.active_train.branch,
            Some(&tip),
        ),
        Err(DomainError::ReviewGateFailed(_))
    ));
}
