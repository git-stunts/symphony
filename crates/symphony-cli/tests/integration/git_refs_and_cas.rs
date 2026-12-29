//! Integration tests for commit-backed JSON CAS refs across SHA-1 and SHA-256 Git repos.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use symphony_cli::adapters::{
    ClockAdapter, EXIT_DOMAIN, EXIT_USAGE_OR_ENV, GitAdapter, GitError, ObjectFormat,
    UsageOrEnvError,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-cli-refs-{label}-{pid}-{id}"));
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

fn init_repo(dir: &Path, format: ObjectFormat) {
    let fmt_arg = format.as_git_name();
    let status = Command::new("git")
        .args([
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={fmt_arg}"),
        ])
        .arg(dir)
        .status()
        .expect("git init should execute");
    assert!(status.success(), "git init failed for {fmt_arg}");

    for (key, val) in [
        ("user.name", "symphony-test"),
        ("user.email", "symphony-test@example.invalid"),
    ] {
        let cfg = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["config", key, val])
            .status()
            .expect("git config should execute");
        assert!(cfg.success());
    }

    fs::write(dir.join("README.txt"), "initial\n").expect("README write should succeed");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["add", "README.txt"])
            .status()
            .expect("git add")
            .success()
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["commit", "-qm", "initial commit"])
            .status()
            .expect("git commit")
            .success()
    );
}

fn fixed_clock() -> ClockAdapter {
    ClockAdapter::from_override("2026-12-28T00:00:00Z").expect("fixed clock should parse")
}

fn assert_json_cas_lifecycle(format: ObjectFormat) {
    let tmp = TempDir::new("cas-lifecycle");
    init_repo(tmp.path(), format);

    let git = GitAdapter::discover(tmp.path(), fixed_clock()).expect("discover should succeed");
    assert_eq!(git.object_format(), format);
    assert_eq!(git.zero_oid().len(), format.oid_hex_len());
    assert_eq!(
        fs::canonicalize(git.repo_main_root().expect("repo_main_root")).expect("canon root"),
        fs::canonicalize(tmp.path()).expect("canon tmp")
    );
    assert_eq!(
        git.default_base_branch().expect("default_base_branch"),
        "main"
    );

    let state_ref = "refs/symphony/concerts/c1/state";

    // Missing ref returns None.
    assert!(!git.ref_exists(state_ref).expect("ref_exists"));
    assert_eq!(git.ref_oid(state_ref).expect("ref_oid"), None);
    assert_eq!(git.ref_read_json(state_ref).expect("ref_read_json"), None);
    assert!(matches!(
        git.ref_read_json_required(state_ref),
        Err(GitError::RefNotFound { .. })
    ));

    // Create commit-backed JSON ref with expected absent (None -> zero OID).
    let payload_v1 = r#"{"schema_version":2,"epoch":1}"#;
    let oid_v1 = git
        .ref_try_create_json_cas(state_ref, payload_v1, "symphony(c1): init state epoch=1")
        .expect("initial ref_try_create_json_cas should succeed");
    assert_eq!(oid_v1.len(), format.oid_hex_len());
    assert_eq!(
        git.ref_oid(state_ref).expect("ref_oid").as_deref(),
        Some(oid_v1.as_str())
    );
    assert_eq!(
        git.ref_read_json_required(state_ref)
            .expect("read v1")
            .trim(),
        payload_v1
    );

    // Verify commit author/committer identity and deterministic timestamp match Bash parity.
    // Note: 2026-12-28T00:00:00Z == Unix epoch 1798416000 (`%at` is Git-version-invariant).
    let show_meta = Command::new("git")
        .arg("-C")
        .arg(tmp.path())
        .args(["show", "-s", "--format=%an|%ae|%at|%s", &oid_v1])
        .output()
        .expect("git show metadata");
    assert!(show_meta.status.success());
    assert_eq!(
        String::from_utf8_lossy(&show_meta.stdout).trim(),
        "git-symphony|symphony@git-stunts.local|1798416000|symphony(c1): init state epoch=1"
    );

    // Duplicate create fails with typed CasConflict.
    let dup_err = git
        .ref_try_create_json_cas(state_ref, r#"{"epoch":99}"#, "duplicate create")
        .expect_err("duplicate create must fail with CasConflict");
    assert_eq!(dup_err.exit_code(), EXIT_DOMAIN);
    assert!(matches!(dup_err, GitError::CasConflict { .. }));

    // Update with matching old OID succeeds and links parent commit.
    let payload_v2 = r#"{"schema_version":2,"epoch":2}"#;
    let oid_v2 = git
        .ref_write_json_cas(
            state_ref,
            payload_v2,
            Some(&oid_v1),
            "symphony(c1): update state epoch=2",
        )
        .expect("CAS update with matching OID should succeed");
    assert_ne!(oid_v1, oid_v2);
    assert_eq!(
        git.ref_read_json_required(state_ref)
            .expect("read v2")
            .trim(),
        payload_v2
    );

    let parent_out = Command::new("git")
        .arg("-C")
        .arg(tmp.path())
        .args(["rev-parse", &format!("{oid_v2}^1")])
        .output()
        .expect("rev-parse parent");
    assert!(parent_out.status.success());
    assert_eq!(String::from_utf8_lossy(&parent_out.stdout).trim(), oid_v1);

    // Stale expected OID fails with typed CasConflict and preserves v2.
    let stale_err = git
        .ref_write_json_cas(state_ref, r#"{"epoch":3}"#, Some(&oid_v1), "stale update")
        .expect_err("stale CAS update must fail");
    assert_eq!(stale_err.exit_code(), EXIT_DOMAIN);
    assert!(matches!(stale_err, GitError::CasConflict { .. }));
    assert_eq!(
        git.ref_oid(state_ref).expect("ref_oid").as_deref(),
        Some(oid_v2.as_str())
    );

    // Delete with stale OID fails with CasConflict; delete with current OID succeeds.
    let del_stale = git
        .ref_delete_cas(state_ref, &oid_v1)
        .expect_err("stale delete must fail");
    assert!(matches!(del_stale, GitError::CasConflict { .. }));
    git.ref_delete_cas(state_ref, &oid_v2)
        .expect("matching CAS delete should succeed");
    assert_eq!(git.ref_oid(state_ref).expect("ref_oid after delete"), None);
}

#[test]
fn commit_backed_json_cas_lifecycle_works_in_sha1_repo() {
    // Oracle: refs.sh ref_write_json_cas / ref_try_create_json_cas / ref_delete_cas on SHA-1.
    assert_json_cas_lifecycle(ObjectFormat::Sha1);
}

#[test]
fn commit_backed_json_cas_lifecycle_works_in_sha256_repo() {
    // Oracle: issue #8 & #20 SHA-256 64-zero OID parity.
    assert_json_cas_lifecycle(ObjectFormat::Sha256);
}

#[test]
fn ref_enumeration_lists_symphony_refs_and_json_entries_in_sorted_order() {
    // Oracle: refs.sh list_local_claims_json / for-each-ref under refs/symphony/*.
    let tmp = TempDir::new("enum");
    init_repo(tmp.path(), ObjectFormat::Sha256);
    let git = GitAdapter::discover(tmp.path(), fixed_clock()).expect("discover");

    let r_b = "refs/symphony/claims/q/org/repo/20";
    let r_a = "refs/symphony/claims/q/org/repo/10";
    let oid_b = git
        .ref_try_create_json_cas(r_b, r#"{"issue":"org/repo#20"}"#, "claim 20")
        .expect("create b");
    let oid_a = git
        .ref_try_create_json_cas(r_a, r#"{"issue":"org/repo#10"}"#, "claim 10")
        .expect("create a");

    let refs = git
        .list_refs(&["refs/symphony/claims/"])
        .expect("list_refs");
    assert_eq!(refs.len(), 2);
    assert_eq!(refs.first().map(|r| r.reference.as_str()), Some(r_a));
    assert_eq!(refs.first().map(|r| r.oid.as_str()), Some(oid_a.as_str()));
    assert_eq!(refs.get(1).map(|r| r.reference.as_str()), Some(r_b));
    assert_eq!(refs.get(1).map(|r| r.oid.as_str()), Some(oid_b.as_str()));

    let json_entries = git
        .list_ref_json_entries(&["refs/symphony/claims/"])
        .expect("list_ref_json_entries");
    assert_eq!(json_entries.len(), 2);
    assert_eq!(
        json_entries.first().map(|e| e.payload_json.trim()),
        Some(r#"{"issue":"org/repo#10"}"#)
    );
    assert_eq!(
        json_entries.get(1).map(|e| e.payload_json.trim()),
        Some(r#"{"issue":"org/repo#20"}"#)
    );
}

fn assert_concurrent_claim_race(format: ObjectFormat) {
    let tmp = TempDir::new("race");
    init_repo(tmp.path(), format);
    let git = Arc::new(GitAdapter::discover(tmp.path(), fixed_clock()).expect("discover"));

    let thread_count = 6_usize;
    let barrier = Arc::new(Barrier::new(thread_count));
    let claim_ref = "refs/symphony/claims/q/org/repo/99";

    let handles: Vec<_> = (0..thread_count)
        .map(|idx| {
            let g = Arc::clone(&git);
            let b = Arc::clone(&barrier);
            thread::spawn(move || {
                b.wait();
                let payload = format!(r#"{{"holder":"worker-{idx}"}}"#);
                (
                    idx,
                    g.ref_try_create_json_cas(claim_ref, &payload, &format!("claim by {idx}")),
                )
            })
        })
        .collect();

    let mut winners = Vec::new();
    let mut conflicts = 0_usize;
    for handle in handles {
        let (idx, res) = handle.join().expect("worker thread should not panic");
        match res {
            Ok(oid) => winners.push((idx, oid)),
            Err(GitError::CasConflict { .. }) => conflicts += 1,
            Err(other) => {
                assert!(
                    matches!(other, GitError::CasConflict { .. }),
                    "unexpected error in race: {other}"
                );
            }
        }
    }

    assert_eq!(winners.len(), 1, "exactly one thread must win the CAS race");
    assert_eq!(
        conflicts,
        thread_count - 1,
        "all losing threads must receive typed CasConflict"
    );

    let (winner_idx, winner_oid) = winners.first().expect("one winner");
    assert_eq!(
        git.ref_oid(claim_ref).expect("final oid").as_deref(),
        Some(winner_oid.as_str())
    );
    assert_eq!(
        git.ref_read_json_required(claim_ref)
            .expect("final payload")
            .trim(),
        format!(r#"{{"holder":"worker-{winner_idx}"}}"#)
    );
}

#[test]
fn concurrent_ref_try_create_json_cas_has_single_winner_in_sha1_repo() {
    // Oracle: issue #20 stress test — concurrent creators produce 1 winner and N-1 conflicts.
    assert_concurrent_claim_race(ObjectFormat::Sha1);
}

#[test]
fn concurrent_ref_try_create_json_cas_has_single_winner_in_sha256_repo() {
    // Oracle: issue #20 stress test on SHA-256 repos.
    assert_concurrent_claim_race(ObjectFormat::Sha256);
}

#[test]
fn missing_git_binary_fails_closed_with_usage_or_env_exit_two() {
    // Oracle: issue #20 known failure mode — missing git on PATH exits 2, never panics.
    let tmp = TempDir::new("missing-git");
    let err = GitAdapter::with_env(tmp.path(), "git", Some(OsString::from("")), fixed_clock())
        .expect_err("missing git must fail closed");

    assert_eq!(err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        err,
        GitError::UsageOrEnv(UsageOrEnvError::MissingBinary { .. })
    ));
}

#[test]
fn discover_outside_git_repository_fails_closed_with_exit_two() {
    // Oracle: common.sh repo_main_root exits 2 when invoked outside a Git repository.
    let tmp = TempDir::new("not-a-repo");
    let err = GitAdapter::discover(tmp.path(), fixed_clock())
        .expect_err("non-repo directory must fail closed");

    assert_eq!(err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        err,
        GitError::UsageOrEnv(UsageOrEnvError::NotAGitRepository { .. })
    ));
}

#[test]
fn ref_write_json_cas_with_verify_aborts_atomically_when_verified_ref_moves() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXMK — landing CAS write verifies the reviewed train tip
    // OID in the same git update-ref --stdin transaction as updating state_ref.
    let tmp = TempDir::new("cas-verify");
    init_repo(tmp.path(), ObjectFormat::Sha1);
    let git = GitAdapter::discover(tmp.path(), fixed_clock()).expect("discover");

    let state_ref = "refs/symphony/concerts/c1/state";
    let train_ref = "refs/heads/main";
    let train_oid_1 = git
        .ref_oid(train_ref)
        .expect("read main oid")
        .expect("main exists");
    let state_oid_1 = git
        .ref_try_create_json_cas(state_ref, r#"{"epoch":1}"#, "init state")
        .expect("create state");

    // 1. Matching verified ref succeeds atomically.
    let state_oid_2 = git
        .ref_write_json_cas_with_verify(
            state_ref,
            r#"{"epoch":2}"#,
            Some(&state_oid_1),
            "land epoch 2",
            &[(train_ref, &train_oid_1)],
        )
        .expect("matching verify + state CAS must succeed");
    assert_eq!(
        git.ref_oid(state_ref).expect("state oid").as_deref(),
        Some(state_oid_2.as_str())
    );

    // 2. Advance train_ref directly with git, then attempt CAS with the stale train_oid_1 ->
    //    must fail with CasConflict and leave state_ref untouched at state_oid_2!
    fs::write(tmp.path().join("moved.txt"), "drift\n").expect("write moved");
    let add = Command::new("git")
        .current_dir(tmp.path())
        .args(["add", "moved.txt"])
        .status()
        .expect("git add");
    assert!(add.success());
    let commit = Command::new("git")
        .current_dir(tmp.path())
        .args(["commit", "-qm", "direct git update to train branch"])
        .status()
        .expect("git commit");
    assert!(commit.success());

    let err = git
        .ref_write_json_cas_with_verify(
            state_ref,
            r#"{"epoch":3}"#,
            Some(&state_oid_2),
            "land epoch 3",
            &[(train_ref, &train_oid_1)],
        )
        .expect_err("moved train_ref must abort transaction");
    assert!(
        matches!(err, GitError::CasConflict { ref reference, .. } if reference == train_ref),
        "expected CasConflict naming {train_ref}, got: {err:?}"
    );
    assert_eq!(
        git.ref_oid(state_ref).expect("state unchanged").as_deref(),
        Some(state_oid_2.as_str()),
        "state_ref must remain untouched when train verify fails"
    );
}
