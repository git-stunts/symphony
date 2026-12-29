//! Pure domain tests for commit-SHA-bound train review attestations (`ReviewVerdict`,
//! `TrainReviewRecord`, `apply_record_review`, `compute_train_review_status`, and legacy state
//! compatibility).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test code fails loudly on domain invariant violations"
)]

use std::collections::BTreeMap;

use symphony_core::error::{CoreError, DomainError, ExitCode};
use symphony_core::graph::{AdmissionPolicy, build_admission_from_dag_only};
use symphony_core::json::parse_json;
use symphony_core::model::{
    ConcertId, ConcertState, IssueSelector, Oid, ReviewPolicy, ReviewVerdict, TaskaliskDag,
    TrainIssueRecord, TrainLimits, TrainReviewRecord, TrainSlug,
};
use symphony_core::state::{
    BoardedIssueSpec, FlipTrainInput, InitInput, MarkLandedInput, RecordReviewInput,
    apply_flip_train, apply_mark_landed, apply_record_review, compute_train_review_status,
    init_concert,
};

const SIMPLE_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "1111111111111111111111111111111111111111111111111111111111111111",
  "source": { "repository": "example/review", "roots": [] },
  "nodes": [
    { "id": "example/review#1", "title": "Task 1", "state": "open", "status": "open", "wave": 0, "rank": 1 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/review#1"],
  "critical_path": ["example/review#1"]
}"#;

fn sha1(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 40).collect::<String>()).expect("valid sha1")
}

fn sha256(ch: char) -> Oid {
    Oid::parse(&std::iter::repeat_n(ch, 64).collect::<String>()).expect("valid sha256")
}

fn init_sample_state() -> ConcertState {
    let dag = TaskaliskDag::from_json_str(SIMPLE_DAG_JSON).expect("valid dag");
    let admission =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let mut state = init_concert(
        InitInput {
            concert_id: ConcertId::parse("rev1").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/rev1/a".to_owned(),
            train_worktree: "/tmp/wt/rev1/train-a".to_owned(),
            adopted_train: false,
            boarded: vec![BoardedIssueSpec {
                selector: IssueSelector::parse("example/review#1").expect("selector"),
                merge_sha: Some(sha1('0')),
            }],
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T18:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init")
    .state;
    state.train_issues.insert(
        "a".to_owned(),
        vec![TrainIssueRecord {
            issue: "example/review#1".to_owned(),
            issue_num: 1,
            branch: Some("symphony/rev1/example/review/issue-1".to_owned()),
            merge_sha: Some(sha1('1').as_str().to_owned()),
            adopted: None,
            merged_at: "2026-12-29T18:00:00Z".to_owned(),
        }],
    );
    state
}

#[test]
fn review_verdict_parses_canonical_baker_street_verdicts_and_rejects_invalid_with_domain_exit_code()
{
    // Oracle: Issue #12 acceptance — four canonical Baker Street verdicts; invalid verdict exits 1.
    let valid = [
        ("READY", ReviewVerdict::Ready),
        ("CHANGES_REQUIRED", ReviewVerdict::ChangesRequired),
        (
            "INVESTIGATION_REQUIRED",
            ReviewVerdict::InvestigationRequired,
        ),
        ("BLOCKED", ReviewVerdict::Blocked),
    ];
    for (raw, expected) in valid {
        let parsed = ReviewVerdict::parse(raw).expect("canonical verdict must parse");
        assert_eq!(parsed, expected);
        assert_eq!(parsed.as_str(), raw);
        assert_eq!(parsed.to_string(), raw);
    }

    for invalid in ["", "ready", "APPROVED", "LGTM", "changes_required", "PASS"] {
        let err = ReviewVerdict::parse(invalid).expect_err("non-canonical verdict must fail");
        assert!(matches!(err, DomainError::InvalidReviewVerdict { .. }));
        let core_err: CoreError = err.into();
        assert_eq!(core_err.exit_code(), ExitCode::Domain);
        assert_eq!(core_err.exit_code().code(), 1);
    }
}

#[test]
fn train_review_record_json_round_trips_sha1_sha256_and_optional_evidence() {
    // Oracle: Issue #12 — review record stores reviewer, verdict, full OID, optional evidence, recorded_at.
    let with_ev = TrainReviewRecord {
        reviewer: "baker-street".to_owned(),
        verdict: ReviewVerdict::Ready,
        sha: sha1('a'),
        evidence: Some("pr-comment://789".to_owned()),
        recorded_at: "2026-12-29T18:10:00Z".to_owned(),
    };
    let decoded_ev = TrainReviewRecord::from_json(&with_ev.to_json()).expect("round-trip sha1");
    assert_eq!(decoded_ev, with_ev);

    let without_ev = TrainReviewRecord {
        reviewer: "codex".to_owned(),
        verdict: ReviewVerdict::InvestigationRequired,
        sha: sha256('f'),
        evidence: None,
        recorded_at: "2026-12-29T18:15:00Z".to_owned(),
    };
    let encoded_none = without_ev.to_json();
    assert_eq!(
        encoded_none.get("evidence"),
        Some(&symphony_core::json::JsonValue::Null)
    );
    let decoded_none = TrainReviewRecord::from_json(&encoded_none).expect("round-trip sha256");
    assert_eq!(decoded_none, without_ev);

    let bad_verdict = parse_json(
        r#"{"reviewer":"baker-street","verdict":"LGTM","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","evidence":null,"recorded_at":"2026-12-29T18:00:00Z"}"#,
    )
    .expect("json");
    assert!(TrainReviewRecord::from_json(&bad_verdict).is_err());

    let bad_sha = parse_json(
        r#"{"reviewer":"baker-street","verdict":"READY","sha":"shortsha","evidence":null,"recorded_at":"2026-12-29T18:00:00Z"}"#,
    )
    .expect("json");
    assert!(TrainReviewRecord::from_json(&bad_sha).is_err());
}

#[test]
fn legacy_concert_state_without_train_reviews_decodes_empty_and_init_initializes_map() {
    // Oracle: Issue #12 safe intermediate state — missing train_reviews defaults to {}, init emits {}.
    let legacy_raw = r#"{
  "schema_version": 2,
  "concert_id": "legacy1",
  "roadmap": null,
  "execution_repo": "example/review",
  "sem_capacities": {},
  "worktrees_dir": "/tmp/wt",
  "remote": null,
  "base_branch": "main",
  "epoch": 3,
  "created_at": "2026-12-29T16:00:00Z",
  "updated_at": "2026-12-29T16:00:00Z",
  "active_train": {
    "slug": "a",
    "branch": "train/legacy1/a",
    "worktree": "/tmp/wt/legacy1/train-a",
    "base_ref": "main",
    "adopted": false,
    "created_at": "2026-12-29T16:00:00Z"
  },
  "in_flight_trains": [],
  "landed_trains": [],
  "merged_tasks": [],
  "parked_tasks": {},
  "ejection_holds": {},
  "reconciled_tasks": [],
  "train_issues": { "a": [] },
  "ejected_tasks": []
}"#;
    let legacy = ConcertState::from_json_str(legacy_raw).expect("legacy state decodes");
    assert!(legacy.train_reviews.is_empty());

    let initialized = init_sample_state();
    assert!(initialized.train_reviews.is_empty());
    let encoded = initialized.to_json();
    assert_eq!(
        encoded
            .get("train_reviews")
            .and_then(symphony_core::json::JsonValue::as_object)
            .map(BTreeMap::len),
        Some(0),
        "init must serialize train_reviews as empty JSON object"
    );
}

fn seed_boarded_issue_on_a(state: &ConcertState) -> ConcertState {
    let mut next = state.clone();
    next.train_issues.entry("a".to_owned()).or_default().push(
        symphony_core::model::TrainIssueRecord {
            issue: "example/demo#1".to_owned(),
            issue_num: 1,
            branch: Some("symphony/rev1/issue-1".to_owned()),
            merge_sha: Some(sha1('1').as_str().to_owned()),
            adopted: None,
            merged_at: "2026-12-29T18:01:30Z".to_owned(),
        },
    );
    next
}

#[test]
fn apply_record_review_appends_history_bumps_epoch_and_supports_in_flight_trains() {
    // Oracle: Issue #12 test plan — append CHANGES_REQUIRED then READY, preserve across flip-train, record on in-flight.
    let state = init_sample_state();
    let head_a = sha1('1');

    let r1 = apply_record_review(
        &state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::ChangesRequired,
            sha: head_a.clone(),
            train_head_sha: head_a.clone(),
            evidence: Some("review/1".to_owned()),
            now: "2026-12-29T18:01:00Z".to_owned(),
        },
    )
    .expect("first review");
    assert_eq!(r1.state.epoch, 2);
    assert_eq!(r1.state.updated_at, "2026-12-29T18:01:00Z");
    assert_eq!(r1.state.train_reviews["a"].len(), 1);
    assert_eq!(
        r1.state.train_reviews["a"][0].verdict,
        ReviewVerdict::ChangesRequired
    );

    let r2 = apply_record_review(
        &r1.state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::Ready,
            sha: head_a.clone(),
            train_head_sha: head_a.clone(),
            evidence: None,
            now: "2026-12-29T18:02:00Z".to_owned(),
        },
    )
    .expect("second review");
    assert_eq!(r2.state.epoch, 3);
    assert_eq!(r2.state.train_reviews["a"].len(), 2);
    assert_eq!(r2.state.train_reviews["a"][1].verdict, ReviewVerdict::Ready);
    assert_eq!(r2.state.train_reviews["a"][1].evidence, None);

    // Flip train a -> b (seed one boarded issue on a to satisfy #11 non-empty train guard)
    // and record another review on in-flight train a.
    let ready_to_flip = seed_boarded_issue_on_a(&r2.state);
    let flipped = apply_flip_train(
        &ready_to_flip,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T18:03:00Z".to_owned(),
        },
    )
    .expect("flip");
    let head_a_v2 = sha1('2');
    let r3 = apply_record_review(
        &flipped.state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            reviewer: "codex".to_owned(),
            verdict: ReviewVerdict::Blocked,
            sha: head_a_v2.clone(),
            train_head_sha: head_a_v2,
            evidence: Some("audit://2".to_owned()),
            now: "2026-12-29T18:04:00Z".to_owned(),
        },
    )
    .expect("review on in-flight train a");
    assert_eq!(r3.train.slug.as_str(), "a");
    assert_eq!(r3.state.epoch, 5);
    assert_eq!(r3.state.train_reviews["a"].len(), 3);
    assert!(!r3.state.train_reviews.contains_key("b"));
}

#[test]
fn apply_record_review_refuses_mismatched_sha_unknown_train_and_landed_trains() {
    // Oracle: Issue #12 acceptance — exit 1 on SHA mismatch, missing train, or already-landed train.
    let state = init_sample_state();

    // 1. Mismatched SHA
    let mismatch = apply_record_review(
        &state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::Ready,
            sha: sha1('a'),
            train_head_sha: sha1('b'),
            evidence: None,
            now: "2026-12-29T18:01:00Z".to_owned(),
        },
    )
    .expect_err("mismatched sha must fail");
    assert!(matches!(
        mismatch,
        CoreError::Domain(DomainError::ReviewShaMismatch { .. })
    ));
    assert_eq!(mismatch.exit_code(), ExitCode::Domain);

    // 2. Unknown train
    let unknown = apply_record_review(
        &state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("zzz").expect("zzz"),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::Ready,
            sha: sha1('a'),
            train_head_sha: sha1('a'),
            evidence: None,
            now: "2026-12-29T18:01:00Z".to_owned(),
        },
    )
    .expect_err("unknown train must fail");
    assert!(matches!(
        unknown,
        CoreError::Domain(DomainError::TrainNotFound { .. })
    ));

    // 3. Already-landed active train (marked landed directly without flip-train)
    let landed_active = apply_mark_landed(
        &state,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T18:02:00Z".to_owned(),
        },
    )
    .expect("mark active train landed");
    let err_landed_active = apply_record_review(
        &landed_active.state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::Ready,
            sha: sha1('a'),
            train_head_sha: sha1('a'),
            evidence: None,
            now: "2026-12-29T18:03:00Z".to_owned(),
        },
    )
    .expect_err("landed active train must fail");
    assert!(matches!(
        err_landed_active,
        CoreError::Domain(DomainError::TrainAlreadyLanded { .. })
    ));

    // 4. Already-landed in-flight train (seed one boarded issue on a to satisfy #11 non-empty train guard)
    let ready_to_flip = seed_boarded_issue_on_a(&state);
    let flipped = apply_flip_train(
        &ready_to_flip,
        &FlipTrainInput {
            next_slug: None,
            now: "2026-12-29T18:02:00Z".to_owned(),
        },
    )
    .expect("flip");
    let landed_inflight = apply_mark_landed(
        &flipped.state,
        &MarkLandedInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            now: "2026-12-29T18:03:00Z".to_owned(),
        },
    )
    .expect("land in-flight a");
    let err_landed_inflight = apply_record_review(
        &landed_inflight.state,
        &RecordReviewInput {
            train_slug: TrainSlug::parse("a").expect("a"),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::Ready,
            sha: sha1('a'),
            train_head_sha: sha1('a'),
            evidence: None,
            now: "2026-12-29T18:04:00Z".to_owned(),
        },
    )
    .expect_err("landed in-flight train must fail");
    assert!(matches!(
        err_landed_inflight,
        CoreError::Domain(DomainError::TrainAlreadyLanded { .. })
    ));
}

#[test]
fn compute_train_review_status_tracks_latest_review_live_head_staleness_and_missing_branch() {
    // Oracle: Issue #12 — review_current is true iff latest_review.sha == live refs/heads/<branch>.
    let state = init_sample_state();
    let slug_a = TrainSlug::parse("a").expect("a");
    let head1 = sha256('1');
    let head2 = sha256('2');

    // No reviews yet -> latest_review None, review_current false.
    let s0 = compute_train_review_status(&state, &slug_a, Some(&head1));
    assert_eq!(s0.latest_review, None);
    assert!(!s0.review_current);

    // Record CHANGES_REQUIRED then READY at head1.
    let r1 = apply_record_review(
        &state,
        &RecordReviewInput {
            train_slug: slug_a.clone(),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::ChangesRequired,
            sha: head1.clone(),
            train_head_sha: head1.clone(),
            evidence: None,
            now: "2026-12-29T18:01:00Z".to_owned(),
        },
    )
    .expect("r1");
    let r2 = apply_record_review(
        &r1.state,
        &RecordReviewInput {
            train_slug: slug_a.clone(),
            reviewer: "baker-street".to_owned(),
            verdict: ReviewVerdict::Ready,
            sha: head1.clone(),
            train_head_sha: head1.clone(),
            evidence: Some("receipt://ok".to_owned()),
            now: "2026-12-29T18:02:00Z".to_owned(),
        },
    )
    .expect("r2");

    // Matching live HEAD -> READY + review_current true.
    let s_cur = compute_train_review_status(&r2.state, &slug_a, Some(&head1));
    assert!(s_cur.review_current);
    assert_eq!(
        s_cur.latest_review.as_ref().map(|r| r.verdict),
        Some(ReviewVerdict::Ready)
    );

    // Live HEAD advanced to head2 -> review_current flips to false.
    let s_stale = compute_train_review_status(&r2.state, &slug_a, Some(&head2));
    assert!(!s_stale.review_current);
    assert_eq!(
        s_stale.latest_review.as_ref().map(|r| r.verdict),
        Some(ReviewVerdict::Ready)
    );

    // Missing branch ref -> review_current false.
    let s_missing = compute_train_review_status(&r2.state, &slug_a, None);
    assert!(!s_missing.review_current);
    assert!(s_missing.latest_review.is_some());
}
