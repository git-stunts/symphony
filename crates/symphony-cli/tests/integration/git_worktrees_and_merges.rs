//! Integration tests for Git worktrees (spaces & symlinks), cleanliness, merges, and reverts.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_cli::adapters::{
    ClockAdapter, EXIT_DOMAIN, GitAdapter, GitError, WorktreeAddSpec, WorktreeRemoveMode,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-cli-wt-{label}-{pid}-{id}"));
        fs::create_dir_all(&path).expect("temp dir should be created");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn init_repo(dir: &Path) {
    assert!(
        Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(dir)
            .status()
            .expect("git init")
            .success()
    );
    for (k, v) in [
        ("user.name", "symphony-test"),
        ("user.email", "symphony-test@example.invalid"),
    ] {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["config", k, v])
                .status()
                .expect("git config")
                .success()
        );
    }
    fs::write(dir.join("shared.txt"), "line1\n").expect("write shared.txt");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["add", "shared.txt"])
            .status()
            .expect("git add")
            .success()
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["commit", "-qm", "initial"])
            .status()
            .expect("git commit")
            .success()
    );
}

fn commit_file(wt: &Path, file: &str, contents: &str, msg: &str) {
    fs::write(wt.join(file), contents).expect("write file");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(wt)
            .args(["add", "--", file])
            .status()
            .expect("git add")
            .success()
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(wt)
            .args(["commit", "-qm", msg])
            .status()
            .expect("git commit")
            .success()
    );
}

fn fixed_clock() -> ClockAdapter {
    ClockAdapter::from_override("2026-12-28T00:00:00Z").expect("fixed clock")
}

#[test]
fn worktree_lookup_and_registration_handle_spaces_and_symlinks() {
    // Oracle: issue #20 risk — worktree list --porcelain parsing with spaces and symlinks.
    let tmp = TempDir::new("spaces-symlinks");
    let repo_dir = tmp.path().join("main repo");
    fs::create_dir_all(&repo_dir).expect("create repo dir");
    init_repo(&repo_dir);

    let wt_base = tmp.path().join("worktree root with spaces");
    fs::create_dir_all(&wt_base).expect("create wt base");
    let symlink_base = tmp.path().join("wt-link");
    symlink(&wt_base, &symlink_base).expect("create symlink to spaced dir");

    let git = GitAdapter::discover(&repo_dir, fixed_clock()).expect("discover");
    let wt_real = wt_base.join("train a");
    git.worktree_add(
        &wt_real,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("train/c1/a"),
            start_point: String::from("main"),
        },
    )
    .expect("worktree_add should succeed in path with spaces");

    let found = git
        .find_worktree_for_branch("train/c1/a")
        .expect("find_worktree_for_branch")
        .expect("worktree must be found");
    assert_eq!(
        fs::canonicalize(&found).expect("canon found"),
        fs::canonicalize(&wt_real).expect("canon expected")
    );

    assert!(
        git.is_worktree_registered(&wt_real)
            .expect("real path registered")
    );
    let wt_via_symlink = symlink_base.join("train a");
    assert!(
        git.is_worktree_registered(&wt_via_symlink)
            .expect("symlinked path must resolve as registered")
    );

    // Dirty vs clean detection.
    assert!(git.is_worktree_clean(&wt_real).expect("clean initially"));
    fs::write(wt_real.join("untracked.tmp"), "dirty\n").expect("write dirty file");
    assert!(
        !git.is_worktree_clean(&wt_real)
            .expect("dirty with untracked")
    );

    // Safe remove fails on dirty worktree; Force remove succeeds.
    assert!(
        git.worktree_remove(&wt_real, WorktreeRemoveMode::Safe)
            .is_err()
    );
    git.worktree_remove(&wt_real, WorktreeRemoveMode::Force)
        .expect("force remove should succeed");
    git.worktree_prune().expect("worktree prune");
    assert!(
        !git.is_worktree_registered(&wt_real)
            .expect("unregistered after remove")
    );
}

#[test]
fn merge_no_ff_succeeds_and_conflict_aborts_cleanly() {
    // Oracle: worker.sh merge-to-train --no-ff and clean merge --abort on conflict.
    let tmp = TempDir::new("merge");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    init_repo(&repo_dir);

    let git = GitAdapter::discover(&repo_dir, fixed_clock()).expect("discover");
    let train_wt = tmp.path().join("train-a");
    let feat_clean_wt = tmp.path().join("feat-clean");
    let feat_conflict_wt = tmp.path().join("feat-conflict");

    git.worktree_add(
        &train_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("train/c1/a"),
            start_point: String::from("main"),
        },
    )
    .expect("add train wt");
    git.worktree_add(
        &feat_clean_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("feat/clean"),
            start_point: String::from("train/c1/a"),
        },
    )
    .expect("add clean feat wt");
    git.worktree_add(
        &feat_conflict_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("feat/conflict"),
            start_point: String::from("train/c1/a"),
        },
    )
    .expect("add conflict feat wt");

    commit_file(&feat_clean_wt, "shared.txt", "clean-change\n", "clean edit");
    commit_file(
        &feat_conflict_wt,
        "shared.txt",
        "conflicting-change\n",
        "conflict edit",
    );

    let merge_sha = git
        .merge_no_ff(&train_wt, "feat/clean", "symphony(c1): board feat/clean")
        .expect("clean --no-ff merge should succeed");
    assert_eq!(merge_sha.len(), 40);
    assert!(
        git.is_worktree_clean(&train_wt)
            .expect("train clean after merge")
    );

    // Verify merge commit has 2 parents (true --no-ff) via GitAdapter helpers too.
    let parents = git
        .commit_parents(&merge_sha, Some(&train_wt))
        .expect("commit_parents");
    assert_eq!(parents.len(), 2, "merge commit must have two parents");
    assert_eq!(
        git.commit_subject(&merge_sha, Some(&train_wt))
            .expect("commit_subject"),
        "symphony(c1): board feat/clean"
    );
    assert!(
        git.is_ancestor("feat/clean", "HEAD", Some(&train_wt))
            .expect("is_ancestor")
    );
    let merges = git
        .rev_list_merges("main..HEAD", Some(&train_wt))
        .expect("rev_list_merges");
    assert_eq!(merges, vec![merge_sha.clone()]);

    // Conflicting merge must return MergeConflict AND restore clean worktree at previous HEAD.
    let conflict_err = git
        .merge_no_ff(
            &train_wt,
            "feat/conflict",
            "symphony(c1): board feat/conflict",
        )
        .expect_err("conflicting merge must fail");
    assert_eq!(conflict_err.exit_code(), EXIT_DOMAIN);
    assert!(matches!(conflict_err, GitError::MergeConflict { .. }));
    assert!(
        git.is_worktree_clean(&train_wt)
            .expect("train must be clean after merge --abort")
    );

    let head_after = Command::new("git")
        .arg("-C")
        .arg(&train_wt)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("rev-parse HEAD");
    assert_eq!(
        String::from_utf8_lossy(&head_after.stdout).trim(),
        merge_sha
    );
}

#[test]
fn revert_merge_commit_succeeds_and_conflict_aborts_cleanly() {
    // Oracle: conductor.sh eject revert -m 1 and clean revert --abort on conflict.
    let tmp = TempDir::new("revert");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    init_repo(&repo_dir);

    let git = GitAdapter::discover(&repo_dir, fixed_clock()).expect("discover");
    let train_wt = tmp.path().join("train-a");
    let feat1_wt = tmp.path().join("feat-1");
    let feat2_wt = tmp.path().join("feat-2");

    git.worktree_add(
        &train_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("train/c1/a"),
            start_point: String::from("main"),
        },
    )
    .expect("train wt");
    git.worktree_add(
        &feat1_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("feat/one"),
            start_point: String::from("train/c1/a"),
        },
    )
    .expect("feat1 wt");
    commit_file(&feat1_wt, "shared.txt", "step-1\n", "step 1");
    let merge1_sha = git
        .merge_no_ff(&train_wt, "feat/one", "board feat/one")
        .expect("merge 1");

    // Branch feat/two on top of merge1 and overwrite shared.txt so reverting merge1 conflicts.
    git.worktree_add(
        &feat2_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("feat/two"),
            start_point: String::from("train/c1/a"),
        },
    )
    .expect("feat2 wt");
    commit_file(&feat2_wt, "shared.txt", "step-2-on-step-1\n", "step 2");
    let merge2_sha = git
        .merge_no_ff(&train_wt, "feat/two", "board feat/two")
        .expect("merge 2");

    // Reverting merge1 now conflicts with merge2 -> must abort cleanly and keep merge2 HEAD.
    let conflict_err = git
        .revert_merge_commit(&train_wt, &merge1_sha)
        .expect_err("reverting merge1 under merge2 should conflict");
    assert_eq!(conflict_err.exit_code(), EXIT_DOMAIN);
    assert!(matches!(conflict_err, GitError::RevertConflict { .. }));
    assert!(
        git.is_worktree_clean(&train_wt)
            .expect("train clean after revert --abort")
    );

    // Reverting merge2 succeeds cleanly and restores step-1.
    let revert2_sha = git
        .revert_merge_commit(&train_wt, &merge2_sha)
        .expect("reverting latest merge2 should succeed");
    assert_ne!(revert2_sha, merge2_sha);
    assert!(
        git.is_worktree_clean(&train_wt)
            .expect("clean after revert")
    );
    assert_eq!(
        fs::read_to_string(train_wt.join("shared.txt")).expect("read shared.txt"),
        "step-1\n"
    );
}

#[test]
fn merge_no_ff_merges_exact_commit_oid_even_after_branch_advances() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXMS — merge_no_ff accepts an exact commit OID so a later
    // commit on the task branch cannot slip into the merge after diff/tip verification.
    let tmp = TempDir::new("merge-exact-oid");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    init_repo(&repo_dir);

    let git = GitAdapter::discover(&repo_dir, fixed_clock()).expect("discover");
    let train_wt = tmp.path().join("train-a");
    let task_wt = tmp.path().join("task-1");

    git.worktree_add(
        &train_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("train/c1/a"),
            start_point: String::from("main"),
        },
    )
    .expect("train wt");
    git.worktree_add(
        &task_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from("feat/oid-bound"),
            start_point: String::from("train/c1/a"),
        },
    )
    .expect("task wt");

    commit_file(&task_wt, "measured.txt", "ok\n", "measured commit");
    let measured_oid = git
        .resolve_commit("refs/heads/feat/oid-bound", None)
        .expect("measured oid");

    // Advance branch AFTER capturing measured_oid.
    commit_file(&task_wt, "unmeasured.txt", "extra\n", "unmeasured commit");
    let newer_oid = git
        .resolve_commit("refs/heads/feat/oid-bound", None)
        .expect("newer oid");
    assert_ne!(measured_oid, newer_oid);

    let merge_sha = git
        .merge_no_ff(&train_wt, &measured_oid, "board exact measured oid")
        .expect("merge exact oid");
    let parents = git
        .commit_parents(&merge_sha, Some(&train_wt))
        .expect("parents");
    assert_eq!(
        parents.get(1).map(String::as_str),
        Some(measured_oid.as_str())
    );
    assert!(train_wt.join("measured.txt").is_file());
    assert!(!train_wt.join("unmeasured.txt").exists());
}
