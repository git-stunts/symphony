//! Golden wire-format round-trip tests against real Bash `schema_version: 2` JSON payloads,
//! identifier normalization, `RefSlug` encoding, OID validation, and exit-code mappings.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    reason = "integration tests assert loudly on golden fixture invariants"
)]

use std::collections::BTreeMap;

use symphony_core::error::{CoreError, DomainError, ExitCode, PortError, UsageError};
use symphony_core::graph::{
    AdmissionPolicy, DagContainerSpec, build_admission_from_dag_only, build_dag_container,
};
use symphony_core::json::{JsonValue, parse_json};
use symphony_core::model::{
    AdmissionLedger, ClaimPayload, ConcertId, ConcertState, DagContainer, DiscoveriesContainer,
    EjectionHoldStatus, IssueId, IssueSelector, MeterRequest, ObjectFormat, Oid,
    PendingMergeIntent, RefSlug, RepoSlug, TaskaliskDag, TrainSlug, normalize_issue_key,
    normalize_meters, parse_semaphore_capacity,
};
use symphony_core::sha256::sha256_text_line;

#[test]
fn golden_bash_concert_state_round_trips_with_exact_wire_schema() {
    // Oracle: lib/symphony/concert.sh locked_init + conductor.sh eject/reconcile/flip-train JSON schema
    let raw = r#"{
  "schema_version": 2,
  "concert_id": "sym1",
  "roadmap": "git-stunts/symphony#17",
  "execution_repo": "git-stunts/symphony",
  "sem_capacities": { "gpu": 2, "net": 1 },
  "worktrees_dir": "/tmp/symphony-wt",
  "remote": "origin",
  "base_branch": "main",
  "epoch": 8,
  "created_at": "2026-12-29T16:00:00Z",
  "updated_at": "2026-12-29T17:00:00Z",
  "active_train": {
    "slug": "b",
    "branch": "train/sym1/b",
    "worktree": "/tmp/symphony-wt/sym1/train-b",
    "base_ref": "train/sym1/a",
    "adopted": false,
    "created_at": "2026-12-29T16:30:00Z"
  },
  "in_flight_trains": [
    {
      "slug": "a",
      "branch": "train/sym1/a",
      "worktree": "/tmp/symphony-wt/sym1/train-a",
      "base_ref": "main",
      "adopted": false,
      "created_at": "2026-12-29T16:00:00Z",
      "flipped_at": "2026-12-29T16:30:00Z"
    }
  ],
  "landed_trains": [],
  "merged_tasks": ["git-stunts/symphony#18"],
  "parked_tasks": {
    "git-stunts/symphony#10": {
      "issue": "git-stunts/symphony#10",
      "issue_num": 10,
      "kind": "failed",
      "reason": "CI flake",
      "branch": "symphony/sym1/git-stunts/symphony/issue-10",
      "worktree": null,
      "ticket_id": "D-001",
      "parked_at": "2026-12-29T16:40:00Z"
    }
  },
  "ejection_holds": {
    "git-stunts/symphony#11": {
      "issue": "git-stunts/symphony#11",
      "status": "merged",
      "ejected_prerequisites": ["git-stunts/symphony#10"],
      "reason": "prerequisite git-stunts/symphony#10 was ejected (ticket D-001): CI flake",
      "ticket_id": "D-001",
      "held_at": "2026-12-29T16:40:00Z"
    }
  },
  "reconciled_tasks": [
    {
      "issue": "git-stunts/symphony#12",
      "reason": "revalidated",
      "reconciled_at": "2026-12-29T16:50:00Z"
    }
  ],
  "train_issues": {
    "a": [
      {
        "issue": "git-stunts/symphony#18",
        "issue_num": 18,
        "branch": "symphony/sym1/git-stunts/symphony/issue-18",
        "merge_sha": "9954238000000000000000000000000000000000",
        "merged_at": "2026-12-29T16:20:00Z"
      }
    ],
    "b": []
  },
  "train_reviews": {},
  "ejected_tasks": [
    {
      "issue": "git-stunts/symphony#10",
      "train": "a",
      "merge_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "revert_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      "reason": "CI flake",
      "ejected_at": "2026-12-29T16:40:00Z",
      "impacted_downstream": ["git-stunts/symphony#11"],
      "impacted_merged": ["git-stunts/symphony#11"],
      "impacted_claimed": [],
      "impacted_foreign_claimed": ["git-stunts/symphony#13"]
    }
  ]
}"#;

    let original_json = parse_json(raw).expect("valid golden state json");
    let state = ConcertState::from_json_str(raw).expect("concert state decodes");
    assert_eq!(state.schema_version, 2);
    assert_eq!(state.concert_id.as_str(), "sym1");
    assert_eq!(
        state.execution_repo.as_ref().map(RepoSlug::as_str),
        Some("git-stunts/symphony")
    );
    assert_eq!(state.epoch, 8);
    assert_eq!(
        state.ejection_holds["git-stunts/symphony#11"].status,
        EjectionHoldStatus::Merged
    );

    let reencoded = state.to_json();
    assert_eq!(
        reencoded.to_compact_string(),
        original_json.to_compact_string(),
        "round-tripped ConcertState must match golden Bash wire format byte-for-byte"
    );
}

#[test]
fn golden_bash_claim_v2_and_legacy_v1_upgrade_round_trip() {
    // Oracle: lib/symphony/worker.sh locked_claim_next + test_repo_scope_and_claims.sh legacy v1 fixture
    let v2_raw = r#"{
  "schema_version": 2,
  "issue": "git-stunts/symphony#19",
  "issue_num": 19,
  "title": "Implement typed symphony-core domain state machine",
  "concert_id": "sym1",
  "holder": "worker-3",
  "claim_ref": "refs/symphony/claims/q/git-stunts/symphony/19",
  "branch": "symphony/sym1/git-stunts/symphony/issue-19",
  "worktree": "/tmp/wt/sym1/git-stunts--symphony--issue-19",
  "holds": ["device/gpu"],
  "meters": [{ "name": "gpu", "slots": 2 }],
  "claimed_at": "2026-12-29T17:06:14Z",
  "base_train": "train/sym1/b"
}"#;
    let v2_json = parse_json(v2_raw).expect("valid v2 claim");
    let v2 = ClaimPayload::from_json_str(v2_raw).expect("decode v2 claim");
    assert_eq!(
        v2.to_json().to_compact_string(),
        v2_json.to_compact_string()
    );

    let legacy_raw = r#"{
  "schema_version": 1,
  "issue": "x/one#42",
  "issue_num": 42,
  "title": "One #42",
  "concert_id": "c-one",
  "holder": "legacy-worker",
  "branch": "symphony/c-one/issue-42",
  "worktree": "/tmp/wt/c-one/issue-42",
  "claimed_at": "2026-12-28T00:00:00Z",
  "base_train": "train/c-one/a"
}"#;
    let legacy = ClaimPayload::from_json_str(legacy_raw).expect("decode legacy v1 claim");
    assert_eq!(legacy.schema_version, 1);
    assert!(legacy.holds.is_empty());
    assert!(legacy.meters.is_empty());

    let target_same = IssueId::parse("X/ONE#42").expect("valid issue");
    let target_other = IssueId::parse("x/two#42").expect("valid issue");
    assert!(legacy.legacy_matches_issue(&target_same));
    assert!(!legacy.legacy_matches_issue(&target_other));

    // Unqualified legacy claim conservatively matches target on same issue number.
    let minimal_legacy = ClaimPayload::from_json_str(r#"{"issue_num": 42, "concert_id": "c-one"}"#)
        .expect("decode minimal legacy");
    assert!(minimal_legacy.legacy_matches_issue(&target_same));
}

#[test]
fn golden_discoveries_pending_merge_and_admission_ledger_round_trip() {
    let disc_raw = r#"{
  "schema_version": 1,
  "concert_id": "sym1",
  "next_seq": 3,
  "tickets": [
    {
      "id": "D-001",
      "issue": "example/app#4",
      "issue_num": 4,
      "kind": "blocked",
      "reason": "waiting on upstream",
      "evidence": null,
      "branch": "symphony/sym1/example/app/issue-4",
      "status": "open",
      "created_at": "2026-12-29T16:00:00Z",
      "resolved_at": null,
      "resolution": null
    },
    {
      "id": "D-002",
      "issue": "example/app#1",
      "issue_num": 1,
      "kind": "failed",
      "reason": "ejected from train/sym1/a (aaaaaaaaaa -> revert bbbbbbbbbb): broke build",
      "evidence": null,
      "branch": "symphony/sym1/example/app/issue-1",
      "impacted_downstream": ["example/app#2"],
      "impacted_merged": ["example/app#2"],
      "impacted_claimed": [],
      "impacted_foreign_claimed": [],
      "status": "resolved",
      "created_at": "2026-12-29T16:10:00Z",
      "resolved_at": "2026-12-29T16:20:00Z",
      "resolution": "fixed and reboarded"
    }
  ]
}"#;
    let disc = DiscoveriesContainer::from_json_str(disc_raw).expect("decode discoveries");
    assert_eq!(
        disc.to_json().to_compact_string(),
        parse_json(disc_raw).expect("raw json").to_compact_string()
    );

    let pending_raw = r#"{
  "schema_version": 1,
  "concert_id": "sym1",
  "train": "a",
  "train_branch": "train/sym1/a",
  "issue": "example/app#1",
  "branch": "symphony/sym1/example/app/issue-1",
  "before_train_sha": "1111111111111111111111111111111111111111",
  "task_tip_sha": "2222222222222222222222222222222222222222",
  "merge_msg": "symphony(sym1): board example/app#1 (symphony/sym1/example/app/issue-1)",
  "created_at": "2026-12-29T16:00:00Z"
}"#;
    let pending = PendingMergeIntent::from_json_str(pending_raw).expect("decode pending merge");
    assert!(pending.matches_retry(
        "sym1",
        "a",
        "EXAMPLE/APP#001",
        "symphony/sym1/example/app/issue-1",
        "2222222222222222222222222222222222222222"
    ));
    assert_eq!(
        pending.to_json().to_compact_string(),
        parse_json(pending_raw)
            .expect("raw pending")
            .to_compact_string()
    );

    let ledger = AdmissionLedger::default().with_claim(
        ClaimPayload::from_json_str(r#"{"issue":"Example/App#7","issue_num":7,"concert_id":"c1"}"#)
            .expect("claim"),
    );
    assert_eq!(ledger.generation, 1);
    assert!(ledger.claims.contains_key("example/app#7"));
    let decoded_ledger = AdmissionLedger::from_json(&ledger.to_json()).expect("decode ledger");
    assert_eq!(decoded_ledger, ledger);
    let cleared = ledger.without_claim("EXAMPLE/APP#7").expect("removed");
    assert_eq!(cleared.generation, 2);
    assert!(cleared.claims.is_empty());
}

#[test]
fn ref_slug_encoding_and_issue_id_paths_match_bash_semantics() {
    // Oracle: lib/symphony/common.sh encode_ref_segment, issue_claim_key, issue_branch_name, issue_worktree_path
    let cid = ConcertId::parse("lockc").expect("valid concert id");
    let dot_lock = IssueId::parse("X/Y.lock#007").expect("valid issue id");
    assert_eq!(dot_lock.as_str(), "X/Y.lock#7");
    assert_eq!(dot_lock.normalized(), "x/y.lock#7");
    assert_eq!(dot_lock.claim_ref(), "refs/symphony/claims/q/x/y_2elock/7");
    assert_eq!(dot_lock.legacy_claim_ref(), "refs/symphony/claims/7");
    assert_eq!(
        dot_lock.branch_name(&cid),
        "symphony/lockc/x/y_2elock/issue-7"
    );
    assert_eq!(
        dot_lock.worktree_path("/tmp/wt", &cid),
        "/tmp/wt/lockc/x--y_2elock--issue-7"
    );

    let numeric_owner = IssueId::parse("42/my_repo.v2#1").expect("numeric owner valid");
    assert_eq!(
        numeric_owner.claim_ref(),
        "refs/symphony/claims/q/42/my_5frepo_2ev2/1"
    );

    // Round-trip reversible RefSlug decode and collision freedom between `_2e` and `.`.
    let enc_dot = RefSlug::encode("a.b_c");
    let enc_lit = RefSlug::encode("a_2eb_5fc");
    assert_ne!(enc_dot, enc_lit);
    assert_eq!(enc_dot.as_str(), "a_2eb_5fc");
    assert_eq!(enc_dot.decode().expect("decode"), "a.b_c");
    assert_eq!(enc_lit.decode().expect("decode"), "a_2eb_5fc");
    assert!(RefSlug::parse_encoded("bad_99").is_err());
    assert!(RefSlug::parse_encoded("bad.dot").is_err());
}

#[test]
fn train_slug_sequence_and_oid_sha1_sha256_and_exit_codes() {
    let cid = ConcertId::parse("sym1").expect("cid");
    assert_eq!(
        TrainSlug::normalize(&cid, "train/sym1/b")
            .expect("norm")
            .as_str(),
        "b"
    );
    assert_eq!(
        TrainSlug::parse("a")
            .expect("a")
            .next_slug()
            .expect("next")
            .as_str(),
        "b"
    );
    assert_eq!(
        TrainSlug::parse("z")
            .expect("z")
            .next_slug()
            .expect("next")
            .as_str(),
        "t27"
    );
    assert_eq!(
        TrainSlug::parse("t27")
            .expect("t27")
            .next_slug()
            .expect("next")
            .as_str(),
        "t28"
    );
    assert_eq!(
        TrainSlug::parse("alpha")
            .expect("alpha")
            .next_slug()
            .expect("next")
            .as_str(),
        "alpha-next"
    );

    let z1 = Oid::zero(ObjectFormat::Sha1);
    let z256 = Oid::zero(ObjectFormat::Sha256);
    assert_eq!(z1.as_str().len(), 40);
    assert_eq!(z256.as_str().len(), 64);
    assert!(z1.is_zero() && z256.is_zero());
    let upper_sha1 = Oid::parse("ABCDEF0123456789ABCDEF0123456789ABCDEF01").expect("sha1");
    assert_eq!(upper_sha1.format(), ObjectFormat::Sha1);
    assert_eq!(upper_sha1.short(), "abcdef0123");
    let sha256 = Oid::parse("7777777777777777777777777777777777777777777777777777777777777777")
        .expect("sha256");
    assert_eq!(sha256.format(), ObjectFormat::Sha256);
    assert!(Oid::parse("deadbeef").is_err());
    assert!(Oid::parse("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz").is_err());

    assert_eq!(normalize_issue_key("Org/Repo#0042"), "org/repo#42");
    assert_eq!(
        parse_semaphore_capacity("gpu:0=4").expect("cap"),
        ("gpu:0".to_owned(), 4)
    );
    assert!(parse_semaphore_capacity("gpu=0").is_err());
    assert_eq!(IssueSelector::parse("#42").expect("sel").number(), 42);

    let meters = normalize_meters(Some(
        &parse_json(r#"["gpu", "gpu*2", {"name":"net","slots":3}, {"name":"gpu"}]"#).expect("json"),
    ))
    .expect("norm meters");
    assert_eq!(
        meters,
        vec![
            MeterRequest {
                name: "gpu".to_owned(),
                slots: 4
            },
            MeterRequest {
                name: "net".to_owned(),
                slots: 3
            },
        ]
    );

    // Exit code contract: DomainError -> 1, UsageError -> 2, MissingDependency -> 2.
    let domain_err: CoreError = DomainError::TrainNotFound {
        concert_id: "c1".to_owned(),
        slug: "x".to_owned(),
    }
    .into();
    let usage_err: CoreError = UsageError::InvalidConcertId {
        value: "!bad".to_owned(),
    }
    .into();
    assert_eq!(domain_err.exit_code(), ExitCode::Domain);
    assert_eq!(domain_err.exit_code().code(), 1);
    assert_eq!(usage_err.exit_code(), ExitCode::Usage);
    assert_eq!(usage_err.exit_code().code(), 2);
    assert_eq!(
        PortError::MissingDependency {
            binary: "git-locks".to_owned(),
            hint: "install".to_owned()
        }
        .exit_code(),
        ExitCode::Usage
    );
    assert_eq!(
        PortError::CasConflict {
            ref_name: "refs/x".to_owned(),
            expected_oid: "0".to_owned()
        }
        .exit_code(),
        ExitCode::Domain
    );
}

#[test]
fn dag_container_sha256_matches_canonical_sorted_json_line() {
    let raw_dag = r#"{
  "edges": { "declared": [] },
  "nodes": [{ "id": "x/y#1", "title": "A", "state": "open", "status": "open", "wave": 0, "rank": 1 }]
}"#;
    let dag = TaskaliskDag::from_json_str(raw_dag).expect("valid dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let cid = ConcertId::parse("c1").expect("cid");
    let container = build_dag_container(
        &DagContainerSpec {
            concert_id: &cid,
            roadmap: None,
            source_kind: "dag-file",
            receipt: None,
            execution_repo: None,
            captured_at: "2026-12-29T00:00:00Z",
        },
        dag,
        adm,
    );
    assert_eq!(container.dag_sha256.len(), 64);
    let round_trip = DagContainer::from_json(&container.to_json()).expect("round trip dag");
    assert_eq!(round_trip.dag_sha256, container.dag_sha256);
    assert!(round_trip.is_admission_complete());
}

#[test]
fn json_accepts_integral_floats_and_exponents_and_rejects_fractional_or_overflow() {
    // Oracle: PR #29 review — RFC 8259 integral JSON numbers (1.0, 1e0) work where integers are expected.
    for raw in ["1", "1.0", "1.00", "1e0", "1e+0", "1E-0"] {
        let val = parse_json(raw).expect("valid json number");
        assert_eq!(val.as_i64(), Some(1), "as_i64 failed for {raw}");
        assert_eq!(val.as_u64(), Some(1), "as_u64 failed for {raw}");
    }
    assert_eq!(parse_json("2e3").expect("2e3").as_u64(), Some(2000));
    assert_eq!(parse_json("-5.0").expect("-5.0").as_i64(), Some(-5));
    assert_eq!(parse_json("-5.0").expect("-5.0").as_u64(), None);
    assert_eq!(parse_json("-0.0").expect("-0.0").as_i64(), Some(0));
    assert_eq!(parse_json("-0.0").expect("-0.0").as_u64(), Some(0));
    assert_eq!(JsonValue::Float(1.0).as_i64(), Some(1));
    assert_eq!(JsonValue::Float(1.0).as_u64(), Some(1));
    assert_eq!(JsonValue::Float(1.5).as_i64(), None);

    // Non-integral and out-of-range values must remain rejected.
    for raw in ["1.5", "0.0000001", "1e20", "-1e20"] {
        let val = parse_json(raw).expect("valid json number");
        assert_eq!(val.as_i64(), None, "as_i64 must reject {raw}");
        assert_eq!(val.as_u64(), None, "as_u64 must reject {raw}");
    }

    // End-to-end DAG wave and meter slots accept integral floats like 1.0 and 1e0.
    let dag_raw = r#"{
      "edges": { "declared": [] },
      "nodes": [{ "id": "x/y#1", "title": "A", "state": "open", "status": "open", "wave": 1.0, "rank": 1e0 }]
    }"#;
    let dag = TaskaliskDag::from_json_str(dag_raw).expect("DAG with integral float wave/rank");
    assert_eq!(dag.nodes[0].wave, 1);
    assert_eq!(dag.nodes[0].rank, Some(1));

    let meters = normalize_meters(Some(
        &parse_json(r#"[{"name":"gpu","slots":1.0}]"#).expect("json"),
    ))
    .expect("meter slots 1.0 must be accepted");
    assert_eq!(
        meters,
        vec![MeterRequest {
            name: "gpu".to_owned(),
            slots: 1,
        }]
    );

    let frac_meter = normalize_meters(Some(
        &parse_json(r#"[{"name":"gpu","slots":1.5}]"#).expect("json"),
    ));
    assert!(frac_meter.is_err(), "fractional meter slots must fail");
}

#[test]
fn json_compact_serialization_matches_jq_number_canonicalization_and_dag_digest() {
    // Oracle: jq 1.8 `jq -cS` decNumberToString canonicalization for DAG SHA-256 parity.
    let cases = [
        ("0", "0"),
        ("-0", "-0"),
        ("0.0", "0.0"),
        ("-0.0", "-0.0"),
        ("1", "1"),
        ("1.0", "1.0"),
        ("1e0", "1"),
        ("1e1", "1E+1"),
        ("1e20", "1E+20"),
        ("0.000001", "0.000001"),
        ("0.0000001", "1E-7"),
        ("-0.0000001", "-1E-7"),
        ("0.000000123", "1.23E-7"),
        ("0.00000123", "0.00000123"),
        ("1.23e-7", "1.23E-7"),
        ("1.23e-6", "0.00000123"),
        ("1.23e+2", "123"),
        ("1.23e+5", "1.23E+5"),
    ];
    for (input, expected) in cases {
        let parsed = parse_json(input).expect("valid number");
        assert_eq!(
            parsed.to_compact_string(),
            expected,
            "jq -cS parity mismatch for input {input}"
        );
    }

    // Programmatic JsonValue::Float also canonicalizes small exponents compatibly with jq.
    assert_eq!(JsonValue::Float(0.000_000_1).to_compact_string(), "1E-7");

    // DAG digest matches `printf '%s\n' '{"edges":{"declared":[]},"nodes":[],"score":1E-7}' | sha256sum`.
    let raw_dag = r#"{"nodes":[],"edges":{"declared":[]},"score":0.0000001}"#;
    let dag = TaskaliskDag::from_json_str(raw_dag).expect("valid dag");
    let adm =
        build_admission_from_dag_only(&dag, &BTreeMap::new(), AdmissionPolicy::AllowUnadmitted);
    let cid = ConcertId::parse("jq1").expect("cid");
    let container = build_dag_container(
        &DagContainerSpec {
            concert_id: &cid,
            roadmap: None,
            source_kind: "dag-file",
            receipt: None,
            execution_repo: None,
            captured_at: "2026-12-29T00:00:00Z",
        },
        dag,
        adm,
    );
    let expected_compact = r#"{"edges":{"declared":[]},"nodes":[],"score":1E-7}"#;
    assert_eq!(container.dag.raw_json.to_compact_string(), expected_compact);
    assert_eq!(container.dag_sha256, sha256_text_line(expected_compact));
}
