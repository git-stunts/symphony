//! Integration tests for remote `--force-with-lease` CAS claim and admission pushes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_cli::adapters::{ClockAdapter, EXIT_DOMAIN, GitAdapter, GitError, ObjectFormat};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-cli-remote-{label}-{pid}-{id}"));
        fs::create_dir_all(&path).expect("temp dir");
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

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .expect("git command should execute");
    assert!(status.success(), "git {} failed", args.join(" "));
}

fn setup_bare_and_two_clones(root: &Path, format: ObjectFormat) -> (PathBuf, PathBuf, PathBuf) {
    let fmt_arg = format!("--object-format={}", format.as_git_name());
    let bare = root.join("origin.git");
    let seed = root.join("seed");
    let clone_a = root.join("clone-a");
    let clone_b = root.join("clone-b");

    assert!(
        Command::new("git")
            .args(["init", "-q", "--bare", "-b", "main", &fmt_arg])
            .arg(&bare)
            .status()
            .expect("bare init")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["init", "-q", "-b", "main", &fmt_arg])
            .arg(&seed)
            .status()
            .expect("seed init")
            .success()
    );
    run_git(&seed, &["config", "user.name", "seed"]);
    run_git(&seed, &["config", "user.email", "seed@example.invalid"]);
    fs::write(seed.join("README.txt"), "seed\n").expect("write README");
    run_git(&seed, &["add", "README.txt"]);
    run_git(&seed, &["commit", "-qm", "seed"]);
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args(["remote", "add", "origin"])
            .arg(&bare)
            .status()
            .expect("remote add")
            .success()
    );
    run_git(&seed, &["push", "-q", "origin", "main"]);

    for clone in [&clone_a, &clone_b] {
        assert!(
            Command::new("git")
                .args(["clone", "-q"])
                .arg(&bare)
                .arg(clone)
                .status()
                .expect("git clone")
                .success()
        );
    }

    (bare, clone_a, clone_b)
}

fn fixed_clock() -> ClockAdapter {
    ClockAdapter::from_override("2026-12-28T00:00:00Z").expect("clock")
}

fn assert_shared_claim_race_and_delete(first: &GitAdapter, second: &GitAdapter) {
    let shared_claim = "refs/symphony/claims/q/org/repo/1";
    let first_oid = first
        .ref_try_create_json_cas(
            shared_claim,
            r#"{"issue":"org/repo#1","holder":"a"}"#,
            "claim a",
        )
        .expect("local claim a");
    let _second_oid = second
        .ref_try_create_json_cas(
            shared_claim,
            r#"{"issue":"org/repo#1","holder":"b"}"#,
            "claim b",
        )
        .expect("local claim b");

    first
        .remote_try_push_claim_cas("origin", shared_claim)
        .expect("first remote push must succeed");
    let conflict = second
        .remote_try_push_claim_cas("origin", shared_claim)
        .expect_err("second remote push on same ref must conflict");
    assert_eq!(conflict.exit_code(), EXIT_DOMAIN);
    assert!(matches!(conflict, GitError::RemoteCasConflict { .. }));

    second
        .remote_fetch_claims("origin")
        .expect("fetch remote claims");
    let mirrored = second
        .list_refs(&["refs/symphony/remote/origin/claims/"])
        .expect("list mirrors");
    assert_eq!(mirrored.len(), 1);
    assert_eq!(
        mirrored.first().map(|r| r.oid.as_str()),
        Some(first_oid.as_str())
    );

    let deleted = first
        .remote_try_delete_claim_cas("origin", shared_claim, &first_oid)
        .expect("delete remote claim");
    assert!(deleted);
    assert_eq!(
        first
            .remote_ref_oid("origin", shared_claim)
            .expect("remote claim deleted"),
        None
    );
}

fn assert_admission_cas_race(first: &GitAdapter, second: &GitAdapter) {
    let first_adm_before = first
        .remote_fetch_admission("origin")
        .expect("fetch admission for first clone");
    let second_adm_before = second
        .remote_fetch_admission("origin")
        .expect("fetch admission for second clone");
    assert_eq!(first_adm_before, None);
    assert_eq!(second_adm_before, None);

    let claim_2 = "refs/symphony/claims/q/org/repo/2";
    let claim_3 = "refs/symphony/claims/q/org/repo/3";
    first
        .ref_try_create_json_cas(claim_2, r#"{"issue":"org/repo#2","holder":"a"}"#, "claim 2")
        .expect("local claim 2");
    second
        .ref_try_create_json_cas(claim_3, r#"{"issue":"org/repo#3","holder":"b"}"#, "claim 3")
        .expect("local claim 3");

    let adm_oid_1 = first
        .remote_try_push_claim_with_admission_cas(
            "origin",
            claim_2,
            r#"{"schema_version":1,"generation":1,"claims":{"org/repo#2":{"holder":"a"}}}"#,
            first_adm_before.as_deref(),
            "admit org/repo#2",
        )
        .expect("first atomic claim+admission push must succeed");

    let adm_conflict = second
        .remote_try_push_claim_with_admission_cas(
            "origin",
            claim_3,
            r#"{"schema_version":1,"generation":1,"claims":{"org/repo#3":{"holder":"b"}}}"#,
            second_adm_before.as_deref(),
            "admit org/repo#3",
        )
        .expect_err("stale admission push must conflict");
    assert!(matches!(adm_conflict, GitError::RemoteCasConflict { .. }));

    assert_eq!(
        second
            .remote_ref_oid("origin", claim_3)
            .expect("check remote claim 3"),
        None,
        "failed atomic push must not publish claim_3"
    );

    let refreshed_adm = second
        .remote_fetch_admission("origin")
        .expect("refetch admission");
    assert_eq!(refreshed_adm.as_deref(), Some(adm_oid_1.as_str()));

    let adm_oid_2 = second
        .remote_try_push_claim_with_admission_cas(
            "origin",
            claim_3,
            r#"{"schema_version":1,"generation":2,"claims":{"org/repo#2":{"holder":"a"},"org/repo#3":{"holder":"b"}}}"#,
            refreshed_adm.as_deref(),
            "admit org/repo#3",
        )
        .expect("refreshed atomic push must succeed");
    assert_ne!(adm_oid_1, adm_oid_2);
    assert!(
        first
            .remote_ref_oid("origin", claim_3)
            .expect("remote claim 3")
            .is_some()
    );
}

fn assert_remote_cas_between_clones(format: ObjectFormat) {
    let tmp = TempDir::new("remote-cas");
    let (_bare, clone_a, clone_b) = setup_bare_and_two_clones(tmp.path(), format);

    let first = GitAdapter::discover(&clone_a, fixed_clock()).expect("discover a");
    let second = GitAdapter::discover(&clone_b, fixed_clock()).expect("discover b");
    assert_eq!(first.object_format(), format);
    assert_eq!(second.object_format(), format);

    assert_shared_claim_race_and_delete(&first, &second);
    assert_admission_cas_race(&first, &second);
}

#[test]
fn remote_claim_and_admission_cas_works_on_sha1_bare_remote() {
    // Oracle: issue #20 acceptance — remote --force-with-lease CAS against bare local remote.
    assert_remote_cas_between_clones(ObjectFormat::Sha1);
}

#[test]
fn remote_claim_and_admission_cas_works_on_sha256_bare_remote() {
    // Oracle: issue #20 acceptance — SHA-256 remote --force-with-lease CAS parity.
    assert_remote_cas_between_clones(ObjectFormat::Sha256);
}
