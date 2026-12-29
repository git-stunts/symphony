//! Pure unit tests for `TrainLimits`, `git diff --numstat -z` parsing (including binary files
//! and renames), cumulative diff aggregation, and hard boarding cap enforcement.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "unit tests assert loudly on train limit invariants"
)]

use std::collections::BTreeMap;

use symphony_core::error::{CoreError, DomainError, TrainLimitKind, UsageError};
use symphony_core::graph::{AdmissionPolicy, build_admission_from_dag_only};
use symphony_core::json::parse_json;
use symphony_core::model::{
    ClaimPayload, ConcertId, ConcertState, DEFAULT_TRAIN_MAX_ISSUES, IssueId, Oid, ReviewPolicy,
    TaskaliskDag, TrainIssueRecord, TrainLimits, TrainSlug,
};
use symphony_core::state::{
    InitInput, MergeToTrainInput, NumstatEntry, TrainDiffSummary, apply_merge_to_train,
    init_concert, parse_numstat_z, parse_positive_train_limit, summarize_cumulative_diff,
    train_caps_reached, validate_train_limits,
};

fn minimal_state(limits: Option<TrainLimits>, boarded_count: usize) -> ConcertState {
    let dag = TaskaliskDag::from_json_str(
        r#"{"source":{"repository":"example/lim"},"nodes":[{"id":"example/lim#1","state":"open","status":"open","wave":0,"rank":1},{"id":"example/lim#2","state":"open","status":"open","wave":0,"rank":2},{"id":"example/lim#3","state":"open","status":"open","wave":0,"rank":3}],"edges":{"declared":[]}}"#,
    )
    .expect("dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let mut state = init_concert(
        InitInput {
            concert_id: ConcertId::parse("limc").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/limc/a".to_owned(),
            train_worktree: "/tmp/wt/limc/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            train_limits: limits.unwrap_or_default(),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T18:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init")
    .state;
    state.train_limits = limits;
    let records: Vec<TrainIssueRecord> = (1..=boarded_count)
        .map(|n| {
            let n_u64 = u64::try_from(n).expect("u64");
            TrainIssueRecord {
                issue: format!("example/lim#{n}"),
                issue_num: n_u64,
                branch: Some(format!("symphony/limc/example/lim/issue-{n}")),
                merge_sha: Some("1111111111111111111111111111111111111111".to_owned()),
                adopted: None,
                merged_at: "2026-12-29T18:00:00Z".to_owned(),
            }
        })
        .collect();
    state.train_issues.insert("a".to_owned(), records);
    state
}

#[test]
fn train_limits_json_round_trip_defaults_and_rejects_zero() {
    let default_limits = TrainLimits::default();
    assert_eq!(default_limits.max_issues, DEFAULT_TRAIN_MAX_ISSUES);
    assert_eq!(default_limits.max_files, None);
    assert_eq!(default_limits.max_lines, None);
    assert!(!default_limits.has_diff_limits());

    let custom = TrainLimits::new(3, Some(15), Some(400)).expect("valid limits");
    assert!(custom.has_diff_limits());
    let decoded = TrainLimits::from_json(&custom.to_json()).expect("round-trip");
    assert_eq!(decoded, custom);

    // Omitting max_issues inside an explicit train_limits object defaults max_issues to 5.
    let partial = parse_json(r#"{"max_files": 8, "max_lines": null}"#).expect("json");
    assert_eq!(
        TrainLimits::from_json(&partial).expect("partial"),
        TrainLimits {
            max_issues: 5,
            max_files: Some(8),
            max_lines: None,
            max_in_flight_trains: 1,
        }
    );

    // Zero or negative values fail closed.
    assert!(matches!(
        TrainLimits::new(0, None, None),
        Err(UsageError::InvalidTrainLimit { .. })
    ));
    assert!(matches!(
        TrainLimits::new(5, Some(0), None),
        Err(UsageError::InvalidTrainLimit { .. })
    ));
    assert!(matches!(
        TrainLimits::new(5, None, Some(0)),
        Err(UsageError::InvalidTrainLimit { .. })
    ));
    for bad in [
        r#"{"max_issues": 0}"#,
        r#"{"max_issues": -1}"#,
        r#"{"max_issues": 5, "max_files": 0}"#,
        r#"{"max_issues": 5, "max_lines": -5}"#,
        r#"{"max_issues": "5"}"#,
    ] {
        let val = parse_json(bad).expect("valid json");
        assert!(TrainLimits::from_json(&val).is_err(), "must reject {bad}");
    }
}

#[test]
fn train_limits_tighten_never_loosens_concert_cap() {
    let concert = TrainLimits::new(3, Some(10), Some(200)).expect("valid");
    assert_eq!(
        concert.with_tightened_max_issues(None).expect("none"),
        concert
    );
    assert_eq!(
        concert
            .with_tightened_max_issues(Some(2))
            .expect("tighten")
            .max_issues,
        2
    );
    assert_eq!(
        concert
            .with_tightened_max_issues(Some(99))
            .expect("no bypass")
            .max_issues,
        3
    );
    assert!(matches!(
        concert.with_tightened_max_issues(Some(0)),
        Err(UsageError::InvalidTrainLimit { .. })
    ));
}

#[test]
fn parse_positive_train_limit_validates_strictly() {
    assert_eq!(parse_positive_train_limit("--train-max", "1").ok(), Some(1));
    assert_eq!(
        parse_positive_train_limit("--train-max-lines", "999999999").ok(),
        Some(999_999_999)
    );
    for bad in ["", "0", "01", "-1", "+5", "12abc", "1000000000", " 5"] {
        assert!(
            matches!(
                parse_positive_train_limit("--flag", bad),
                Err(UsageError::InvalidTrainLimit { .. })
            ),
            "expected InvalidTrainLimit for '{bad}'"
        );
    }
}

#[test]
fn parse_numstat_z_handles_text_binary_renames_spaces_and_malformed_input() {
    // Oracle: git diff --numstat -z wire format verified against git CLI.
    let raw = b"0\t0\t\x00old name.txt\x00new name with space.txt\x00-\t-\tassets/logo.png\x0012\t3\tsrc/lib.rs\x00";
    let entries = parse_numstat_z(raw).expect("parse numstat");
    assert_eq!(
        entries,
        vec![
            NumstatEntry {
                path: b"new name with space.txt".to_vec(),
                added: 0,
                deleted: 0,
                is_binary: false,
            },
            NumstatEntry {
                path: b"assets/logo.png".to_vec(),
                added: 0,
                deleted: 0,
                is_binary: true,
            },
            NumstatEntry {
                path: b"src/lib.rs".to_vec(),
                added: 12,
                deleted: 3,
                is_binary: false,
            },
        ]
    );
    assert_eq!(entries[0].display_path(), "new name with space.txt");

    // Empty diff produces empty entry list.
    assert_eq!(parse_numstat_z(b"").expect("empty"), Vec::new());

    // Malformed records fail closed instead of silently dropping entries.
    assert!(parse_numstat_z(b"not-a-valid-line\0").is_err());
    assert!(parse_numstat_z(b"abc\t1\tfile.rs\0").is_err());
    assert!(parse_numstat_z(b"1\t-\tfile.rs\0").is_err());
    assert!(parse_numstat_z(b"0\t0\t\0only_old_path.rs\0").is_err());
}

#[test]
fn summarize_cumulative_diff_deduplicates_files_handles_binaries_and_saturates() {
    let train = vec![
        NumstatEntry {
            path: b"shared.rs".to_vec(),
            added: 10,
            deleted: 2,
            is_binary: false,
        },
        NumstatEntry {
            path: b"bin.dat".to_vec(),
            added: 0,
            deleted: 0,
            is_binary: true,
        },
    ];
    let candidate = vec![
        NumstatEntry {
            path: b"shared.rs".to_vec(),
            added: 4,
            deleted: 1,
            is_binary: false,
        },
        NumstatEntry {
            path: b"new.rs".to_vec(),
            added: 3,
            deleted: 0,
            is_binary: false,
        },
    ];

    let summary = summarize_cumulative_diff(&train, &candidate);
    // shared.rs deduplicated -> {shared.rs, bin.dat, new.rs} = 3 files; lines = 10+2+0+0+4+1+3+0 = 20.
    assert_eq!(
        summary,
        TrainDiffSummary {
            changed_files: 3,
            changed_lines: 20,
        }
    );

    // Saturating addition prevents arithmetic overflow on extreme counts.
    let huge = vec![NumstatEntry {
        path: b"huge.txt".to_vec(),
        added: u64::MAX,
        deleted: 10,
        is_binary: false,
    }];
    let sat = summarize_cumulative_diff(&huge, &[]);
    assert_eq!(sat.changed_files, 1);
    assert_eq!(sat.changed_lines, u64::MAX);
}

#[test]
fn parse_numstat_z_and_summarize_preserve_non_utf8_path_bytes_distinctly() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXNT — distinct non-UTF-8 Unix filenames must not collapse
    // into the same lossy UTF-8 replacement string when counting changed files.
    let raw = b"1\t0\tfile-\xfe.txt\x001\t0\tfile-\xff.txt\x00";
    let entries = parse_numstat_z(raw).expect("parse non-utf8 numstat");
    assert_eq!(entries.len(), 2);
    let summary = summarize_cumulative_diff(&entries, &[]);
    assert_eq!(summary.changed_files, 2);
    assert_eq!(summary.changed_lines, 2);
}

#[test]
fn validate_train_limits_enforces_exact_boundaries_and_reports_actionable_recovery() {
    let issue = IssueId::parse("example/lim#3").expect("issue");
    let limits = TrainLimits::new(2, Some(3), Some(10)).expect("limits");

    // Exact boundary (1 already boarded -> boarding #2 hits 2 == 2; files 3 == 3; lines 10 == 10) succeeds.
    let state_ok = minimal_state(Some(limits), 1);
    assert!(
        validate_train_limits(
            &state_ok,
            limits,
            Some(TrainDiffSummary {
                changed_files: 3,
                changed_lines: 10,
            }),
            &issue,
        )
        .is_ok()
    );
    assert!(train_caps_reached(
        limits,
        2,
        Some(TrainDiffSummary {
            changed_files: 1,
            changed_lines: 1,
        })
    ));
    assert!(train_caps_reached(
        limits,
        1,
        Some(TrainDiffSummary {
            changed_files: 3,
            changed_lines: 1,
        })
    ));
    assert!(train_caps_reached(
        limits,
        1,
        Some(TrainDiffSummary {
            changed_files: 1,
            changed_lines: 10,
        })
    ));

    // Issue count at cap (2/2) -> refuses #3 with threshold, measured value, and flip-train recovery.
    let state_full = minimal_state(Some(limits), 2);
    let err_issues =
        validate_train_limits(&state_full, limits, None, &issue).expect_err("issue cap reached");
    assert!(matches!(
        err_issues,
        DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Issues,
            measured: 2,
            limit: 2,
            ..
        }
    ));
    let msg_issues = err_issues.to_string();
    assert!(msg_issues.contains("train_max_issues=2"));
    assert!(msg_issues.contains("2/2"));
    assert!(msg_issues.contains("git symphony flip-train --concert limc"));

    // File cap exceeded (4 > 3).
    let err_files = validate_train_limits(
        &state_ok,
        limits,
        Some(TrainDiffSummary {
            changed_files: 4,
            changed_lines: 5,
        }),
        &issue,
    )
    .expect_err("file cap exceeded");
    assert!(matches!(
        err_files,
        DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Files,
            measured: 4,
            limit: 3,
            ..
        }
    ));
    let msg_files = err_files.to_string();
    assert!(msg_files.contains("train_max_files=3"));
    assert!(msg_files.contains('4'));
    assert!(msg_files.contains("git symphony flip-train --concert limc"));

    // Line cap exceeded (11 > 10).
    let err_lines = validate_train_limits(
        &state_ok,
        limits,
        Some(TrainDiffSummary {
            changed_files: 2,
            changed_lines: 11,
        }),
        &issue,
    )
    .expect_err("line cap exceeded");
    assert!(matches!(
        err_lines,
        DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Lines,
            measured: 11,
            limit: 10,
            ..
        }
    ));
    let msg_lines = err_lines.to_string();
    assert!(msg_lines.contains("train_max_lines=10"));
    assert!(msg_lines.contains("11"));
    assert!(msg_lines.contains("git symphony flip-train --concert limc"));

    // Empty train exceeding files/lines sets train_is_empty=true and does NOT advise flip-train.
    let state_empty = minimal_state(Some(limits), 0);
    let err_empty_files = validate_train_limits(
        &state_empty,
        limits,
        Some(TrainDiffSummary {
            changed_files: 4,
            changed_lines: 5,
        }),
        &issue,
    )
    .expect_err("empty train file cap exceeded");
    assert!(matches!(
        err_empty_files,
        DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Files,
            measured: 4,
            limit: 3,
            train_is_empty: true,
            ..
        }
    ));
    let msg_empty_files = err_empty_files.to_string();
    assert!(msg_empty_files.contains("empty train"));
    assert!(!msg_empty_files.contains("flip-train"));
    assert!(msg_empty_files.contains("split"));

    let err_empty_lines = validate_train_limits(
        &state_empty,
        limits,
        Some(TrainDiffSummary {
            changed_files: 2,
            changed_lines: 11,
        }),
        &issue,
    )
    .expect_err("empty train line cap exceeded");
    assert!(matches!(
        err_empty_lines,
        DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Lines,
            measured: 11,
            limit: 10,
            train_is_empty: true,
            ..
        }
    ));
    let msg_empty_lines = err_empty_lines.to_string();
    assert!(msg_empty_lines.contains("empty train"));
    assert!(!msg_empty_lines.contains("flip-train"));
}

#[test]
fn apply_merge_to_train_enforces_concert_cap_and_legacy_default_in_pure_state_machine() {
    let dag = TaskaliskDag::from_json_str(
        r#"{"source":{"repository":"example/lim"},"nodes":[{"id":"example/lim#1","state":"open","status":"open","wave":0,"rank":1},{"id":"example/lim#2","state":"open","status":"open","wave":0,"rank":2}],"edges":{"declared":[]}}"#,
    )
    .expect("dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let init = init_concert(
        InitInput {
            concert_id: ConcertId::parse("pure1").expect("cid"),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: BTreeMap::new(),
            worktrees_dir: "/tmp/wt".to_owned(),
            remote: None,
            base_branch: "main".to_owned(),
            verify_cmd: None,
            train_slug: TrainSlug::parse("a").expect("a"),
            train_branch: "train/pure1/a".to_owned(),
            train_worktree: "/tmp/wt/pure1/train-a".to_owned(),
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: "dag-file".to_owned(),
            receipt: None,
            dag,
            admission: adm,
            train_limits: TrainLimits::new(1, None, None).expect("max 1"),
            review_policy: ReviewPolicy::default(),
            now: "2026-12-29T18:00:00Z".to_owned(),
        },
        &[],
        &[],
    )
    .expect("init");

    let claim1 = ClaimPayload {
        schema_version: 2,
        issue: "example/lim#1".to_owned(),
        issue_num: 1,
        title: "One".to_owned(),
        concert_id: "pure1".to_owned(),
        holder: "w1".to_owned(),
        claim_ref: None,
        branch: "symphony/pure1/example/lim/issue-1".to_owned(),
        worktree: "/tmp/wt/pure1/1".to_owned(),
        holds: Vec::new(),
        meters: Vec::new(),
        claimed_at: "2026-12-29T18:01:00Z".to_owned(),
        base_train: "train/pure1/a".to_owned(),
    };
    let m1 = apply_merge_to_train(
        &init.dag_container,
        &init.state,
        std::slice::from_ref(&claim1),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/lim#1").expect("id1"),
            branch: claim1.branch.clone(),
            merge_sha: Oid::parse("1111111111111111111111111111111111111111").expect("sha"),
            claim: claim1.clone(),
            train_max: 99, // Must NOT bypass concert max_issues=1!
            now: "2026-12-29T18:02:00Z".to_owned(),
        },
    )
    .expect("first issue boards cleanly");
    assert!(m1.train_ready_to_depart);

    let claim2 = ClaimPayload {
        schema_version: 2,
        issue: "example/lim#2".to_owned(),
        issue_num: 2,
        title: "Two".to_owned(),
        concert_id: "pure1".to_owned(),
        holder: "w2".to_owned(),
        claim_ref: None,
        branch: "symphony/pure1/example/lim/issue-2".to_owned(),
        worktree: "/tmp/wt/pure1/2".to_owned(),
        holds: Vec::new(),
        meters: Vec::new(),
        claimed_at: "2026-12-29T18:03:00Z".to_owned(),
        base_train: "train/pure1/a".to_owned(),
    };
    let err2 = apply_merge_to_train(
        &init.dag_container,
        &m1.state,
        std::slice::from_ref(&claim2),
        &[],
        &MergeToTrainInput {
            issue: IssueId::parse("example/lim#2").expect("id2"),
            branch: claim2.branch.clone(),
            merge_sha: Oid::parse("2222222222222222222222222222222222222222").expect("sha"),
            claim: claim2.clone(),
            train_max: 99, // Bypass attempt rejected even at core state-machine boundary!
            now: "2026-12-29T18:04:00Z".to_owned(),
        },
    )
    .expect_err("second issue must be refused at max_issues=1");
    assert!(matches!(
        err2,
        CoreError::Domain(DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Issues,
            measured: 1,
            limit: 1,
            ..
        })
    ));

    // Legacy state with train_limits = None defaults to max_issues = 5.
    let legacy_state = minimal_state(None, 5);
    assert_eq!(
        legacy_state.effective_train_limits(),
        TrainLimits::default()
    );
    assert!(matches!(
        validate_train_limits(
            &legacy_state,
            legacy_state.effective_train_limits(),
            None,
            &IssueId::parse("example/lim#6").expect("id6")
        ),
        Err(DomainError::TrainLimitExceeded {
            kind: TrainLimitKind::Issues,
            measured: 5,
            limit: 5,
            ..
        })
    ));
}
