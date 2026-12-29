//! Unit tests for pure `mark-landed` ancestry planning and verification in `symphony-core`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::{BTreeMap, BTreeSet};

use symphony_core::error::DomainError;
use symphony_core::metadata::SCHEMA_VERSION;
use symphony_core::model::{
    ConcertId, ConcertState, EjectedTaskRecord, RepoSlug, TrainInfo, TrainIssueRecord, TrainSlug,
};
use symphony_core::state::{
    AncestryProbe, BoardedCommitCheck, plan_mark_landed_ancestry, verify_mark_landed_ancestry,
};

const NOW: &str = "2026-12-29T18:20:00Z";

fn train_info(cid: &str, slug: &str, adopted: bool) -> TrainInfo {
    let concert_id = ConcertId::parse(cid).expect("cid");
    let train_slug = TrainSlug::parse(slug).expect("slug");
    TrainInfo {
        branch: train_slug.branch_name(&concert_id),
        worktree: format!("/tmp/wt/{cid}/train-{slug}"),
        slug: train_slug,
        base_ref: String::from("main"),
        adopted,
        created_at: NOW.to_owned(),
        flipped_at: None,
        landed_at: None,
    }
}

fn base_state(cid: &str, active_slug: &str) -> ConcertState {
    let concert_id = ConcertId::parse(cid).expect("cid");
    let active_train = train_info(cid, active_slug, false);
    let mut train_issues = BTreeMap::new();
    train_issues.insert(active_slug.to_owned(), Vec::new());

    ConcertState {
        schema_version: SCHEMA_VERSION,
        concert_id,
        roadmap: None,
        execution_repo: Some(RepoSlug::parse("example/demo").expect("repo")),
        sem_capacities: BTreeMap::new(),
        worktrees_dir: String::from("/tmp/wt"),
        remote: None,
        base_branch: String::from("main"),
        verify_cmd: None,
        epoch: 1,
        created_at: NOW.to_owned(),
        updated_at: NOW.to_owned(),
        active_train,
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

fn boarded_record(
    issue: &str,
    num: u64,
    merge_sha: Option<&str>,
    adopted: Option<bool>,
) -> TrainIssueRecord {
    TrainIssueRecord {
        issue: issue.to_owned(),
        issue_num: num,
        branch: merge_sha.map(|_| format!("symphony/c1/issue-{num}")),
        merge_sha: merge_sha.map(str::to_owned),
        adopted,
        merged_at: NOW.to_owned(),
    }
}

#[test]
fn plan_collects_recorded_merge_shas_and_adopted_null_entries() {
    // Oracle: Issue #13 Approach — entries with merge_sha produce individual commit checks;
    // entries with merge_sha == null (or empty) populate adopted_without_sha.
    let mut state = base_state("c1", "b");
    let train_a = train_info("c1", "a", true);
    state.in_flight_trains.push(train_a);
    state.train_issues.insert(
        String::from("a"),
        vec![
            boarded_record("example/demo#1", 1, None, Some(true)),
            boarded_record("example/demo#2", 2, Some("   "), Some(true)),
            boarded_record(
                "example/demo#3",
                3,
                Some("1111111111111111111111111111111111111111"),
                None,
            ),
        ],
    );

    let slug = TrainSlug::parse("a").expect("slug");
    let plan = plan_mark_landed_ancestry(&state, &slug).expect("plan");
    assert_eq!(plan.train_slug, slug);
    assert_eq!(plan.train_branch, "train/c1/a");
    assert_eq!(
        plan.commit_checks,
        vec![BoardedCommitCheck {
            issue: String::from("example/demo#3"),
            merge_sha: String::from("1111111111111111111111111111111111111111"),
        }]
    );
    assert_eq!(
        plan.adopted_without_sha,
        vec![
            String::from("example/demo#1"),
            String::from("example/demo#2")
        ]
    );
}

#[test]
fn plan_ignores_ejected_issues_removed_from_train_issues() {
    // Oracle: Issue #13 Acceptance — ejected issues live in ejected_tasks and are absent from
    // train_issues[slug], so they never appear in the ancestry check plan.
    let mut state = base_state("c1", "a");
    state.train_issues.insert(
        String::from("a"),
        vec![boarded_record(
            "example/demo#3",
            3,
            Some("3333333333333333333333333333333333333333"),
            None,
        )],
    );
    state.ejected_tasks.push(EjectedTaskRecord {
        issue: String::from("example/demo#1"),
        train: String::from("a"),
        merge_sha: String::from("1111111111111111111111111111111111111111"),
        revert_sha: String::from("2222222222222222222222222222222222222222"),
        reason: String::from("reverted"),
        ejected_at: NOW.to_owned(),
        impacted_downstream: Vec::new(),
        impacted_merged: Vec::new(),
        impacted_claimed: Vec::new(),
        impacted_foreign_claimed: Vec::new(),
    });

    let slug = TrainSlug::parse("a").expect("slug");
    let plan = plan_mark_landed_ancestry(&state, &slug).expect("plan");
    assert_eq!(plan.commit_checks.len(), 1);
    assert_eq!(plan.commit_checks[0].issue, "example/demo#3");
    assert_eq!(plan.adopted_without_sha.len(), 0);
}

#[test]
fn plan_rejects_already_landed_and_unknown_trains() {
    // Oracle: existing mark-landed domain errors must be returned before ancestry checks.
    let mut state = base_state("c1", "b");
    let mut landed = train_info("c1", "a", false);
    landed.landed_at = Some(NOW.to_owned());
    state.landed_trains.push(landed);

    let err_landed =
        plan_mark_landed_ancestry(&state, &TrainSlug::parse("a").expect("a")).unwrap_err();
    assert!(matches!(err_landed, DomainError::TrainAlreadyLanded { .. }));

    let err_missing =
        plan_mark_landed_ancestry(&state, &TrainSlug::parse("zzz").expect("zzz")).unwrap_err();
    assert!(matches!(err_missing, DomainError::TrainNotFound { .. }));
}

#[test]
fn verify_succeeds_when_all_boarded_commits_are_ancestors() {
    let mut state = base_state("c1", "a");
    let sha1 = "1111111111111111111111111111111111111111";
    let sha2 = "2222222222222222222222222222222222222222";
    state.train_issues.insert(
        String::from("a"),
        vec![
            boarded_record("example/demo#1", 1, Some(sha1), None),
            boarded_record("example/demo#2", 2, Some(sha2), None),
        ],
    );

    let plan = plan_mark_landed_ancestry(&state, &TrainSlug::parse("a").expect("a")).expect("plan");
    let mut probed = Vec::new();
    let res = verify_mark_landed_ancestry(&state.concert_id, &plan, "main", |rev| {
        probed.push(rev.to_owned());
        Ok::<AncestryProbe, ()>(AncestryProbe::Ancestor)
    })
    .expect("no adapter error");

    assert!(res.is_ok());
    assert_eq!(probed, vec![sha1.to_owned(), sha2.to_owned()]);
}

#[test]
fn verify_lists_all_unreached_and_missing_commits_without_short_circuiting() {
    // Oracle: Issue #13 Approach — refuse with exit 1 listing ALL unreached entries.
    let mut state = base_state("c1", "a");
    let sha1 = "1111111111111111111111111111111111111111";
    let sha2 = "2222222222222222222222222222222222222222";
    let sha3 = "3333333333333333333333333333333333333333";
    state.train_issues.insert(
        String::from("a"),
        vec![
            boarded_record("example/demo#1", 1, Some(sha1), None),
            boarded_record("example/demo#2", 2, Some(sha2), None),
            boarded_record("example/demo#3", 3, Some(sha3), None),
        ],
    );

    let plan = plan_mark_landed_ancestry(&state, &TrainSlug::parse("a").expect("a")).expect("plan");
    let ancestors: BTreeSet<&str> = BTreeSet::from([sha2]);

    let domain_err = verify_mark_landed_ancestry(&state.concert_id, &plan, "origin/main", |rev| {
        if ancestors.contains(rev) {
            Ok::<AncestryProbe, ()>(AncestryProbe::Ancestor)
        } else if rev == sha3 {
            Ok(AncestryProbe::MissingCommit)
        } else {
            Ok(AncestryProbe::NotAncestor {
                resolved_oid: Some(rev.to_owned()),
            })
        }
    })
    .expect("no adapter error")
    .unwrap_err();

    let rendered = domain_err.to_string();
    assert!(
        matches!(
            domain_err,
            DomainError::TrainCommitsNotLanded { ref unreached, .. } if unreached.len() == 2
        ),
        "expected 2 unreached entries, got {domain_err:?}"
    );
    assert!(rendered.contains("origin/main"), "rendered: {rendered}");
    assert!(
        rendered.contains("example/demo#1") && rendered.contains(sha1),
        "rendered: {rendered}"
    );
    assert!(
        rendered.contains("example/demo#3") && rendered.contains(sha3),
        "rendered: {rendered}"
    );
    assert!(
        !rendered.contains(sha2),
        "reached commit must not be listed: {rendered}"
    );
}

#[test]
fn verify_checks_train_branch_tip_for_adopted_entries_without_merge_sha() {
    // Oracle: Issue #13 Approach — legacy adopted entries (merge_sha: null) fall back to
    // checking refs/heads/<train_branch> once for all adopted entries.
    let mut state = base_state("c1", "legacy");
    state.active_train.adopted = true;
    state.train_issues.insert(
        String::from("legacy"),
        vec![
            boarded_record("example/demo#1", 1, None, Some(true)),
            boarded_record("example/demo#2", 2, None, Some(true)),
        ],
    );

    let plan = plan_mark_landed_ancestry(&state, &TrainSlug::parse("legacy").expect("legacy"))
        .expect("plan");
    let mut probed = Vec::new();
    let tip_oid = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    let err = verify_mark_landed_ancestry(&state.concert_id, &plan, "main", |rev| {
        probed.push(rev.to_owned());
        Ok::<AncestryProbe, ()>(AncestryProbe::NotAncestor {
            resolved_oid: Some(tip_oid.to_owned()),
        })
    })
    .expect("no adapter error")
    .unwrap_err();

    assert_eq!(probed, vec![String::from("refs/heads/train/c1/legacy")]);
    let rendered = err.to_string();
    assert!(rendered.contains("example/demo#1"), "rendered: {rendered}");
    assert!(rendered.contains("example/demo#2"), "rendered: {rendered}");
    assert!(
        rendered.contains("refs/heads/train/c1/legacy"),
        "rendered: {rendered}"
    );
    assert!(rendered.contains(tip_oid), "rendered: {rendered}");

    // Missing train branch ref also fails closed clearly.
    let missing_err = verify_mark_landed_ancestry(&state.concert_id, &plan, "main", |_| {
        Ok::<AncestryProbe, ()>(AncestryProbe::MissingCommit)
    })
    .expect("no adapter error")
    .unwrap_err();
    assert!(missing_err.to_string().contains("not found"));

    // When tip is an ancestor, verification succeeds.
    let ok = verify_mark_landed_ancestry(&state.concert_id, &plan, "main", |_| {
        Ok::<AncestryProbe, ()>(AncestryProbe::Ancestor)
    })
    .expect("no adapter error");
    assert!(ok.is_ok());
}

#[test]
fn verify_checks_both_merge_shas_and_adopted_tip_on_mixed_train() {
    let mut state = base_state("c1", "mix");
    let sha2 = "2222222222222222222222222222222222222222";
    state.train_issues.insert(
        String::from("mix"),
        vec![
            boarded_record("example/demo#1", 1, None, Some(true)),
            boarded_record("example/demo#2", 2, Some(sha2), None),
        ],
    );

    let plan =
        plan_mark_landed_ancestry(&state, &TrainSlug::parse("mix").expect("mix")).expect("plan");
    let mut probed = Vec::new();
    let err = verify_mark_landed_ancestry(&state.concert_id, &plan, "main", |rev| {
        probed.push(rev.to_owned());
        Ok::<AncestryProbe, ()>(AncestryProbe::NotAncestor { resolved_oid: None })
    })
    .expect("no adapter error")
    .unwrap_err();

    assert_eq!(
        probed,
        vec![sha2.to_owned(), String::from("refs/heads/train/c1/mix")]
    );
    let rendered = err.to_string();
    assert!(rendered.contains("example/demo#1") && rendered.contains("example/demo#2"));
}

#[test]
fn verify_empty_train_succeeds_without_probing() {
    let state = base_state("c1", "a");
    let plan = plan_mark_landed_ancestry(&state, &TrainSlug::parse("a").expect("a")).expect("plan");
    let mut calls = 0usize;
    let res = verify_mark_landed_ancestry(&state.concert_id, &plan, "main", |_| {
        calls += 1;
        Ok::<AncestryProbe, ()>(AncestryProbe::MissingCommit)
    })
    .expect("no adapter error");
    assert!(res.is_ok());
    assert_eq!(calls, 0);
}
