//! Black-box CLI integration tests for hard train size caps (`--train-max-issues`,
//! `--train-max-files`, `--train-max-lines`, `--train-max` tightening, binary files,
//! legacy concert state fallback, and concurrent `git-locks` contention).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "integration tests fail loudly on multi-step CLI workflows"
)]

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use symphony_core::json::{JsonValue, parse_json};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "symphony-train-limits-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const FOUR_INDEPENDENT_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "4444444444444444444444444444444444444444444444444444444444444444",
  "source": { "repository": "example/cap", "roots": [] },
  "nodes": [
    { "id": "example/cap#1", "title": "Task 1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/cap#2", "title": "Task 2", "state": "open", "status": "open", "wave": 0, "rank": 2 },
    { "id": "example/cap#3", "title": "Task 3", "state": "open", "status": "open", "wave": 0, "rank": 3 },
    { "id": "example/cap#4", "title": "Task 4", "state": "open", "status": "open", "wave": 0, "rank": 4 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/cap#1", "example/cap#2", "example/cap#3", "example/cap#4"]
}"#;

const SIX_INDEPENDENT_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "6666666666666666666666666666666666666666666666666666666666666666",
  "source": { "repository": "example/legacy", "roots": [] },
  "nodes": [
    { "id": "example/legacy#1", "title": "Task 1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/legacy#2", "title": "Task 2", "state": "open", "status": "open", "wave": 0, "rank": 2 },
    { "id": "example/legacy#3", "title": "Task 3", "state": "open", "status": "open", "wave": 0, "rank": 3 },
    { "id": "example/legacy#4", "title": "Task 4", "state": "open", "status": "open", "wave": 0, "rank": 4 },
    { "id": "example/legacy#5", "title": "Task 5", "state": "open", "status": "open", "wave": 0, "rank": 5 },
    { "id": "example/legacy#6", "title": "Task 6", "state": "open", "status": "open", "wave": 0, "rank": 6 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": [
    "example/legacy#1",
    "example/legacy#2",
    "example/legacy#3",
    "example/legacy#4",
    "example/legacy#5",
    "example/legacy#6"
  ]
}"#;

fn git_in(dir: &Path, args: &[&str]) -> Output {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn git_rev_parse(dir: &Path, rev: &str) -> String {
    let out = git_in(dir, &["rev-parse", "--verify", rev]);
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn ref_exists(repo: &Path, refname: &str) -> bool {
    Command::new("git")
        .current_dir(repo)
        .args(["show-ref", "--verify", "--quiet", refname])
        .status()
        .expect("show-ref")
        .success()
}

fn read_json_ref(repo: &Path, refname: &str) -> JsonValue {
    let out = git_in(repo, &["show", &format!("{refname}:payload.json")]);
    parse_json(String::from_utf8_lossy(&out.stdout).trim()).expect("valid ref json")
}

fn write_json_ref(repo: &Path, refname: &str, json: &str, msg: &str) {
    let mut hash_child = Command::new("git")
        .current_dir(repo)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hash-object");
    hash_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(json.as_bytes())
        .expect("write blob");
    let hash_out = hash_child.wait_with_output().expect("wait hash-object");
    assert!(hash_out.status.success(), "hash-object failed");
    let blob = String::from_utf8_lossy(&hash_out.stdout).trim().to_owned();

    let mut tree_child = Command::new("git")
        .current_dir(repo)
        .args(["mktree"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mktree");
    tree_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(format!("100644 blob {blob}\tpayload.json\n").as_bytes())
        .expect("write mktree");
    let tree_out = tree_child.wait_with_output().expect("wait mktree");
    assert!(tree_out.status.success(), "mktree failed");
    let tree = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();

    let commit_out = git_in(repo, &["commit-tree", &tree, "-m", msg]);
    let commit = String::from_utf8_lossy(&commit_out.stdout)
        .trim()
        .to_owned();
    git_in(repo, &["update-ref", refname, &commit]);
}

fn setup_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("create repo dir");
    git_in(dir, &["init", "-q", "-b", "main"]);
    git_in(dir, &["config", "user.name", "symphony-test"]);
    git_in(
        dir,
        &["config", "user.email", "symphony-test@example.invalid"],
    );
    fs::write(dir.join("README.txt"), "initial\n").expect("write README");
    git_in(dir, &["add", "README.txt"]);
    git_in(dir, &["commit", "-qm", "initial commit"]);
}

fn commit_text_file(wt: &Path, rel: &str, content: &str, msg: &str) {
    fs::write(wt.join(rel), content).expect("write file");
    git_in(wt, &["add", "--", rel]);
    git_in(wt, &["commit", "-qm", msg]);
}

fn commit_binary_file(wt: &Path, rel: &str, bytes: &[u8], msg: &str) {
    fs::write(wt.join(rel), bytes).expect("write binary");
    git_in(wt, &["add", "--", rel]);
    git_in(wt, &["commit", "-qm", msg]);
}

fn symphony(repo: &Path, args: &[&str]) -> Output {
    symphony_with_env(repo, args, &[])
}

fn symphony_with_env(repo: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-symphony"));
    cmd.current_dir(repo)
        .args(args)
        .env("SYMPHONY_NOW", "2026-12-29T18:00:00Z")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "15")
        .env("SYMPHONY_HOLDER", "limits-test")
        .env_remove("SYMPHONY_TRAIN_MAX");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("run git-symphony")
}

fn symphony_json(repo: &Path, args: &[&str]) -> JsonValue {
    let out = symphony(repo, args);
    assert!(
        out.status.success(),
        "git-symphony {:?} failed (exit {:?}):\nstdout: {}\nstderr: {}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    parse_json(String::from_utf8_lossy(&out.stdout).trim()).expect("valid json stdout")
}

fn claim_next(repo: &Path, concert: &str, holder: &str) -> (String, String, PathBuf) {
    let cl = symphony_json(
        repo,
        &[
            "claim-next",
            "--concert",
            concert,
            "--holder",
            holder,
            "--json",
        ],
    );
    let issue = cl
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let branch = cl
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();
    let wt = PathBuf::from(
        cl.get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    (issue, branch, wt)
}

#[test]
fn init_persists_train_limits_honors_env_default_and_documents_help_flags() {
    // Oracle: Issue #10 Scope & Contracts touched (init flags, SYMPHONY_TRAIN_MAX default, --help).
    let tmp = TempDir::new("init-persist");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    // Help documents the new init flags and merge-to-train cap enforcement.
    let init_help = symphony(&repo, &["init", "--help"]);
    assert_eq!(init_help.status.code(), Some(0));
    let init_help_text = String::from_utf8_lossy(&init_help.stdout);
    assert!(init_help_text.contains("--train-max-issues"));
    assert!(init_help_text.contains("--train-max-files"));
    assert!(init_help_text.contains("--train-max-lines"));

    let merge_help = symphony(&repo, &["merge-to-train", "--help"]);
    assert_eq!(merge_help.status.code(), Some(0));
    let merge_help_text = String::from_utf8_lossy(&merge_help.stdout);
    assert!(merge_help_text.contains("--train-max"));
    assert!(merge_help_text.contains("train_limits.max_issues"));

    let top_help = symphony(&repo, &["--help"]);
    assert_eq!(top_help.status.code(), Some(0));
    let top_help_text = String::from_utf8_lossy(&top_help.stdout);
    assert!(top_help_text.contains("--train-max-issues"));

    // Explicit flags persist in concert state JSON and status JSON.
    let init_explicit = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "lim1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "3",
            "--train-max-files",
            "12",
            "--train-max-lines",
            "250",
            "--json",
        ],
    );
    let state = read_json_ref(&repo, "refs/symphony/concerts/lim1/state");
    let limits = state
        .get("train_limits")
        .expect("train_limits persisted in concert state");
    assert_eq!(
        limits.get("max_issues").and_then(JsonValue::as_u64),
        Some(3)
    );
    assert_eq!(
        limits.get("max_files").and_then(JsonValue::as_u64),
        Some(12)
    );
    assert_eq!(
        limits.get("max_lines").and_then(JsonValue::as_u64),
        Some(250)
    );
    assert_eq!(
        init_explicit
            .get("train_limits")
            .and_then(|v| v.get("max_issues"))
            .and_then(JsonValue::as_u64),
        Some(3)
    );
    let status_explicit = symphony_json(&repo, &["status", "--concert", "lim1", "--json"]);
    assert_eq!(
        status_explicit
            .get("train_limits")
            .and_then(|v| v.get("max_files"))
            .and_then(JsonValue::as_u64),
        Some(12)
    );
    assert_eq!(
        status_explicit
            .get("train_limits")
            .and_then(|v| v.get("max_lines"))
            .and_then(JsonValue::as_u64),
        Some(250)
    );

    // Defaults: SYMPHONY_TRAIN_MAX sets max_issues when --train-max-issues is omitted,
    // while max_files and max_lines stay null (opt-in).
    let out_env = symphony_with_env(
        &repo,
        &[
            "init",
            "--concert",
            "limenv",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
        &[("SYMPHONY_TRAIN_MAX", "7")],
    );
    assert_eq!(out_env.status.code(), Some(0));
    let state_env = read_json_ref(&repo, "refs/symphony/concerts/limenv/state");
    let limits_env = state_env
        .get("train_limits")
        .expect("train_limits persisted");
    assert_eq!(
        limits_env.get("max_issues").and_then(JsonValue::as_u64),
        Some(7)
    );
    assert_eq!(limits_env.get("max_files"), Some(&JsonValue::Null));
    assert_eq!(limits_env.get("max_lines"), Some(&JsonValue::Null));

    // When neither flag nor SYMPHONY_TRAIN_MAX is set, max_issues defaults to 5.
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "limdef",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );
    let state_def = read_json_ref(&repo, "refs/symphony/concerts/limdef/state");
    assert_eq!(
        state_def
            .get("train_limits")
            .and_then(|v| v.get("max_issues"))
            .and_then(JsonValue::as_u64),
        Some(5)
    );
}

#[test]
fn init_and_merge_reject_zero_negative_and_malformed_train_limit_flags_with_exit_two() {
    // Oracle: Issue #10 Test plan Edges — zero/negative flag validation exits 2.
    let tmp = TempDir::new("bad-flags");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    for (flag, bad_val) in [
        ("--train-max-issues", "0"),
        ("--train-max-issues", "-2"),
        ("--train-max-issues", "abc"),
        ("--train-max-files", "0"),
        ("--train-max-files", "-1"),
        ("--train-max-lines", "0"),
        ("--train-max-lines", "-10"),
        ("--train-max-lines", "01"),
    ] {
        let out = symphony(
            &repo,
            &[
                "init",
                "--concert",
                "bad1",
                "--dag-file",
                &dag_s,
                "--allow-unadmitted-dag",
                "--worktrees",
                &wt_s,
                flag,
                bad_val,
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {flag} {bad_val}, got stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!ref_exists(&repo, "refs/symphony/concerts/bad1/state"));
    }

    // Invalid SYMPHONY_TRAIN_MAX env var on init also fails with exit 2.
    let bad_env = symphony_with_env(
        &repo,
        &[
            "init",
            "--concert",
            "badenv",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
        ],
        &[("SYMPHONY_TRAIN_MAX", "-3")],
    );
    assert_eq!(bad_env.status.code(), Some(2));

    // Invalid --train-max on merge-to-train exits 2.
    for bad_val in ["0", "-1", "nope"] {
        let out = symphony(
            &repo,
            &[
                "merge-to-train",
                "--concert",
                "bad1",
                "--issue",
                "1",
                "--train-max",
                bad_val,
            ],
        );
        assert_eq!(out.status.code(), Some(2));
    }
}

#[test]
fn merge_to_train_enforces_hard_issue_cap_prevents_bypass_and_allows_boarding_after_flip() {
    // Oracle: Issue #10 Golden + Acceptance #1, #3 + Approach (--train-max tighten only, never bypass).
    let tmp = TempDir::new("max-issues");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "ci1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "2",
            "--json",
        ],
    );
    let train_a_wt = wt.join("ci1/train-a");

    // Board #1 (1/2) -> succeeds, train_ready_to_depart=false.
    let (i1, br1, wt1) = claim_next(&repo, "ci1", "w1");
    commit_text_file(&wt1, "f1.txt", "one\n", "task 1");
    let m1 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ci1",
            "--issue",
            &i1,
            "--branch",
            &br1,
            "--json",
        ],
    );
    assert_eq!(
        m1.get("train_ready_to_depart").and_then(JsonValue::as_bool),
        Some(false)
    );

    // Tightening via --train-max 1 refuses #2 before hitting concert cap 2!
    let (i2, br2, wt2) = claim_next(&repo, "ci1", "w2");
    commit_text_file(&wt2, "f2.txt", "two\n", "task 2");
    let tighten_refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ci1",
            "--issue",
            &i2,
            "--branch",
            &br2,
            "--train-max",
            "1",
        ],
    );
    assert_eq!(tighten_refused.status.code(), Some(1));
    assert!(ref_exists(&repo, "refs/symphony/claims/q/example/cap/2"));

    // Boarding #2 without tightening hits exact boundary (2/2) -> succeeds, train_ready_to_depart=true.
    let m2 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ci1",
            "--issue",
            &i2,
            "--branch",
            &br2,
            "--json",
        ],
    );
    assert_eq!(
        m2.get("train_ready_to_depart").and_then(JsonValue::as_bool),
        Some(true)
    );

    // Claim #3 and attempt to board (3 > 2), even with --train-max 99 bypass attempt -> MUST exit 1!
    let (i3, br3, wt3) = claim_next(&repo, "ci1", "w3");
    commit_text_file(&wt3, "f3.txt", "three\n", "task 3");

    let train_head_before = git_rev_parse(&train_a_wt, "HEAD");
    let state_before = read_json_ref(&repo, "refs/symphony/concerts/ci1/state");
    let epoch_before = state_before.get("epoch").and_then(JsonValue::as_u64);

    let refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ci1",
            "--issue",
            &i3,
            "--branch",
            &br3,
            "--train-max",
            "99",
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("train_max_issues=2"),
        "stderr must report threshold: {stderr}"
    );
    assert!(
        stderr.contains("2/2"),
        "stderr must report measured count: {stderr}"
    );
    assert!(
        stderr.contains("git symphony flip-train --concert ci1"),
        "stderr must include flip-train recovery step: {stderr}"
    );

    // Verify ZERO mutation: train HEAD, state epoch, claim ref, branch, worktree all preserved.
    assert_eq!(git_rev_parse(&train_a_wt, "HEAD"), train_head_before);
    let state_after = read_json_ref(&repo, "refs/symphony/concerts/ci1/state");
    assert_eq!(
        state_after.get("epoch").and_then(JsonValue::as_u64),
        epoch_before
    );
    assert!(ref_exists(&repo, "refs/symphony/claims/q/example/cap/3"));
    assert!(ref_exists(&repo, &format!("refs/heads/{br3}")));
    assert!(wt3.is_dir());

    // Flip train -> now #3 boards cleanly onto train/ci1/b!
    let _ = symphony_json(&repo, &["flip-train", "--concert", "ci1", "--json"]);
    let m3 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ci1",
            "--issue",
            &i3,
            "--branch",
            &br3,
            "--json",
        ],
    );
    assert_eq!(m3.get("train").and_then(JsonValue::as_str), Some("b"));
    assert!(!ref_exists(&repo, "refs/symphony/claims/q/example/cap/3"));
}

#[test]
fn merge_to_train_enforces_max_files_with_exact_boundary_overlap_and_flip_recovery() {
    // Oracle: Issue #10 Acceptance #2, #3 + Test plan Edges (files == max_files).
    let tmp = TempDir::new("max-files");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "cf1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "5",
            "--train-max-files",
            "2",
            "--json",
        ],
    );
    let train_a_wt = wt.join("cf1/train-a");

    // #1 touches 1 file (a.txt) -> 1 <= 2 succeeds.
    let (i1, br1, wt1) = claim_next(&repo, "cf1", "w1");
    commit_text_file(&wt1, "a.txt", "line1\n", "add a");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cf1",
            "--issue",
            &i1,
            "--branch",
            &br1,
            "--json",
        ],
    );

    // #2 modifies existing a.txt AND adds b.txt -> deduplicated cumulative 2 == max_files (exact boundary!) -> succeeds!
    let (i2, br2, wt2) = claim_next(&repo, "cf1", "w2");
    commit_text_file(&wt2, "a.txt", "line1\nline1b\n", "edit a");
    commit_text_file(&wt2, "b.txt", "line2\n", "add b");
    let m2 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cf1",
            "--issue",
            &i2,
            "--branch",
            &br2,
            "--json",
        ],
    );
    assert_eq!(
        m2.get("train_ready_to_depart").and_then(JsonValue::as_bool),
        Some(true)
    );

    // #3 touches a 3rd new file (c.txt) -> cumulative 3 > 2 -> MUST refuse with exit 1!
    let (i3, br3, wt3) = claim_next(&repo, "cf1", "w3");
    commit_text_file(&wt3, "c.txt", "line3\n", "add c");

    let head_before = git_rev_parse(&train_a_wt, "HEAD");
    let epoch_before = read_json_ref(&repo, "refs/symphony/concerts/cf1/state")
        .get("epoch")
        .and_then(JsonValue::as_u64);

    let refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cf1",
            "--issue",
            &i3,
            "--branch",
            &br3,
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("3 changed files"),
        "stderr must mention measured 3 files: {stderr}"
    );
    assert!(
        stderr.contains("train_max_files=2"),
        "stderr must mention limit 2 files: {stderr}"
    );
    assert!(
        stderr.contains("git symphony flip-train --concert cf1"),
        "stderr must include flip-train recovery: {stderr}"
    );
    assert_eq!(git_rev_parse(&train_a_wt, "HEAD"), head_before);
    assert_eq!(
        read_json_ref(&repo, "refs/symphony/concerts/cf1/state")
            .get("epoch")
            .and_then(JsonValue::as_u64),
        epoch_before
    );
    assert!(ref_exists(&repo, "refs/symphony/claims/q/example/cap/3"));
    assert!(wt3.is_dir());

    // Flip train -> base_ref is train/cf1/a, so #3's cumulative diff on train b is 1 file <= 2!
    let _ = symphony_json(&repo, &["flip-train", "--concert", "cf1", "--json"]);
    let m3 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cf1",
            "--issue",
            &i3,
            "--branch",
            &br3,
            "--json",
        ],
    );
    assert_eq!(m3.get("train").and_then(JsonValue::as_str), Some("b"));
}

#[test]
fn merge_to_train_enforces_max_lines_and_handles_binary_numstat_cleanly() {
    // Oracle: Issue #10 Acceptance #2, #3 + Edges (lines == max_lines) + Known failure modes (binary '-' in numstat).
    let tmp = TempDir::new("max-lines-binary");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "cl1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "5",
            "--train-max-files",
            "10",
            "--train-max-lines",
            "5",
            "--json",
        ],
    );
    let train_a_wt = wt.join("cl1/train-a");

    // #1 adds a binary file (numstat reports "-\t-\tasset.bin") + 3 text lines -> 3 <= 5 succeeds!
    let (i1, br1, wt1) = claim_next(&repo, "cl1", "w1");
    commit_binary_file(&wt1, "asset.bin", &[0, 1, 2, 255, 0, 42], "add binary");
    commit_text_file(&wt1, "l1.txt", "a\nb\nc\n", "add 3 lines");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cl1",
            "--issue",
            &i1,
            "--branch",
            &br1,
            "--json",
        ],
    );

    // #2 adds 2 text lines -> cumulative 5 == max_lines (exact boundary!) -> succeeds!
    let (i2, br2, wt2) = claim_next(&repo, "cl1", "w2");
    commit_text_file(&wt2, "l2.txt", "d\ne\n", "add 2 lines");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cl1",
            "--issue",
            &i2,
            "--branch",
            &br2,
            "--json",
        ],
    );

    // #3 adds 1 more line -> cumulative 6 > 5 -> MUST refuse with exit 1 and zero mutation!
    let (i3, br3, wt3) = claim_next(&repo, "cl1", "w3");
    commit_text_file(&wt3, "l3.txt", "overflow\n", "add 1 line");
    let head_before = git_rev_parse(&train_a_wt, "HEAD");

    let refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cl1",
            "--issue",
            &i3,
            "--branch",
            &br3,
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("6 changed lines"),
        "stderr must mention measured 6 lines: {stderr}"
    );
    assert!(
        stderr.contains("train_max_lines=5"),
        "stderr must mention limit 5 lines: {stderr}"
    );
    assert!(
        stderr.contains("git symphony flip-train --concert cl1"),
        "stderr must include flip-train recovery: {stderr}"
    );
    assert_eq!(git_rev_parse(&train_a_wt, "HEAD"), head_before);
    assert!(ref_exists(&repo, "refs/symphony/claims/q/example/cap/3"));
    assert!(wt3.is_dir());

    // Flip train -> #3 boards cleanly onto train/cl1/b!
    let _ = symphony_json(&repo, &["flip-train", "--concert", "cl1", "--json"]);
    let m3 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "cl1",
            "--issue",
            &i3,
            "--branch",
            &br3,
            "--json",
        ],
    );
    assert_eq!(m3.get("train").and_then(JsonValue::as_str), Some("b"));
}

#[test]
fn legacy_concert_state_without_train_limits_defaults_to_five_issue_cap() {
    // Oracle: Issue #10 Safe intermediate state + Edges (legacy state without train_limits).
    let tmp = TempDir::new("legacy-state");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, SIX_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "leg1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );

    // Strip train_limits from state ref to simulate a pre-#10 legacy concert state.
    let mut state_val = read_json_ref(&repo, "refs/symphony/concerts/leg1/state");
    if let JsonValue::Object(ref mut map) = state_val {
        map.remove("train_limits");
    }
    write_json_ref(
        &repo,
        "refs/symphony/concerts/leg1/state",
        &state_val.to_pretty_string(),
        "simulate legacy state without train_limits",
    );

    // Board 5 issues -> all 5 succeed (even with big files since max_files/max_lines are null).
    for idx in 1..=5 {
        let (issue, br, twt) = claim_next(&repo, "leg1", &format!("w{idx}"));
        commit_text_file(
            &twt,
            &format!("f{idx}.txt"),
            &"line\n".repeat(100),
            &format!("task {idx}"),
        );
        let _ = symphony_json(
            &repo,
            &[
                "merge-to-train",
                "--concert",
                "leg1",
                "--issue",
                &issue,
                "--branch",
                &br,
                "--json",
            ],
        );
    }

    // 6th issue exceeds default legacy cap of 5 -> refused with exit 1!
    let (i6, br6, wt6) = claim_next(&repo, "leg1", "w6");
    commit_text_file(&wt6, "f6.txt", "sixth\n", "task 6");
    let refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "leg1",
            "--issue",
            &i6,
            "--branch",
            &br6,
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(ref_exists(&repo, "refs/symphony/claims/q/example/legacy/6"));
}

#[test]
fn concurrent_merge_to_train_at_max_issues_minus_one_boards_exactly_one_worker() {
    // Oracle: Issue #10 Fuzz and stress — multi-worker concurrent merge-to-train at max_issues - 1
    // under git-locks lets exactly one worker board and refuses the second cleanly.
    let tmp = TempDir::new("concurrent-cap");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "race1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "2",
            "--json",
        ],
    );

    // Board #1 so train is at max_issues - 1 (1/2).
    let (i1, br1, wt1) = claim_next(&repo, "race1", "w1");
    commit_text_file(&wt1, "r1.txt", "one\n", "task 1");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "race1",
            "--issue",
            &i1,
            "--branch",
            &br1,
            "--json",
        ],
    );

    // Two workers claim #2 and #3 and prepare disjoint commits.
    let (i2, br2, wt2) = claim_next(&repo, "race1", "w2");
    let (i3, br3, wt3) = claim_next(&repo, "race1", "w3");
    commit_text_file(&wt2, "r2.txt", "two\n", "task 2");
    commit_text_file(&wt3, "r3.txt", "three\n", "task 3");

    let barrier = Arc::new(Barrier::new(2));
    let repo_a = repo.clone();
    let b_a = Arc::clone(&barrier);
    let i2_c = i2.clone();
    let br2_c = br2.clone();
    let h1 = thread::spawn(move || {
        b_a.wait();
        symphony(
            &repo_a,
            &[
                "merge-to-train",
                "--concert",
                "race1",
                "--issue",
                &i2_c,
                "--branch",
                &br2_c,
                "--json",
            ],
        )
    });

    let repo_b = repo.clone();
    let b_b = Arc::clone(&barrier);
    let i3_c = i3.clone();
    let br3_c = br3.clone();
    let h2 = thread::spawn(move || {
        b_b.wait();
        symphony(
            &repo_b,
            &[
                "merge-to-train",
                "--concert",
                "race1",
                "--issue",
                &i3_c,
                "--branch",
                &br3_c,
                "--json",
            ],
        )
    });

    let out1 = h1.join().expect("thread 1");
    let out2 = h2.join().expect("thread 2");
    let mut codes = vec![out1.status.code(), out2.status.code()];
    codes.sort();
    assert_eq!(
        codes,
        vec![Some(0), Some(1)],
        "exactly one worker must board and the other must be refused with exit 1;\nworker1 ({:?}): {}\nworker2 ({:?}): {}",
        out1.status.code(),
        String::from_utf8_lossy(&out1.stderr),
        out2.status.code(),
        String::from_utf8_lossy(&out2.stderr),
    );

    let state = read_json_ref(&repo, "refs/symphony/concerts/race1/state");
    let boarded_len = state
        .get("train_issues")
        .and_then(|v| v.get("a"))
        .and_then(JsonValue::as_array)
        .map(<[_]>::len);
    assert_eq!(boarded_len, Some(2));

    // Exactly one of claims #2 / #3 was released, and the loser's claim + worktree survived!
    let c2_exists = ref_exists(&repo, "refs/symphony/claims/q/example/cap/2");
    let c3_exists = ref_exists(&repo, "refs/symphony/claims/q/example/cap/3");
    assert_ne!(c2_exists, c3_exists, "loser claim must be preserved");
    if c2_exists {
        assert!(wt2.is_dir(), "loser #2 worktree preserved");
    } else {
        assert!(wt3.is_dir(), "loser #3 worktree preserved");
    }
}

#[test]
fn merge_to_train_reports_oversized_single_task_on_empty_train_without_suggesting_flip_train() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXMZ — when active_train is empty and one task alone exceeds
    // max_files/max_lines, explain the single task exceeds the cap on an empty train and recommend
    // splitting/reducing/raising the cap/parking rather than flip-train.
    let tmp = TempDir::new("oversized-empty");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "ov1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-files",
            "1",
            "--json",
        ],
    );

    let (i1, br1, wt1) = claim_next(&repo, "ov1", "w1");
    fs::write(wt1.join("a.txt"), "a\n").expect("write a");
    fs::write(wt1.join("b.txt"), "b\n").expect("write b");
    git_in(&wt1, &["add", "a.txt", "b.txt"]);
    git_in(&wt1, &["commit", "-qm", "two files"]);

    let refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ov1",
            "--issue",
            &i1,
            "--branch",
            &br1,
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    let err = String::from_utf8_lossy(&refused.stderr);
    assert!(
        err.contains("empty train"),
        "expected empty-train diagnostic, got: {err}"
    );
    assert!(
        !err.contains("run 'git symphony flip-train"),
        "must not recommend flip-train on an empty train, got: {err}"
    );
    assert!(
        err.contains("split") || err.contains("Split"),
        "expected split/reduce recovery guidance, got: {err}"
    );
}

#[test]
fn merge_to_train_measures_prospective_merged_diff_for_overwrites_and_renames() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXNg — measure the prospective merged tree against the train
    // base so overwriting or renaming a train-added file does not overcount lines or files.
    let tmp = TempDir::new("prospective-diff");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, FOUR_INDEPENDENT_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    // Case 1: max_lines=2; task 1 adds f.txt ("old\n"), task 2 branches from train and replaces
    // with "new\n". Final merged diff vs main has 1 line (<= 2), not 3!
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "pd1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "5",
            "--train-max-lines",
            "2",
            "--json",
        ],
    );
    let (i1, br1, wt1) = claim_next(&repo, "pd1", "w1");
    commit_text_file(&wt1, "f.txt", "old\n", "add f.txt");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "pd1",
            "--issue",
            &i1,
            "--branch",
            &br1,
            "--json",
        ],
    );

    let (i2, br2, wt2) = claim_next(&repo, "pd1", "w2");
    commit_text_file(&wt2, "f.txt", "new\n", "replace f.txt");
    let m2 = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "pd1",
            "--issue",
            &i2,
            "--branch",
            &br2,
            "--json",
        ],
    );
    assert_eq!(
        m2.get("train_ready_to_depart").and_then(JsonValue::as_bool),
        Some(false),
        "1 changed line < max_lines=2 must not falsely set train_ready_to_depart"
    );

    // Case 2: max_files=1; task 1 adds a.txt, task 2 renames a.txt -> b.txt. Final merged diff
    // vs main changes 1 file (b.txt), not 2!
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "pd2",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--train-max-issues",
            "5",
            "--train-max-files",
            "1",
            "--json",
        ],
    );
    let (j1, jbr1, jwt1) = claim_next(&repo, "pd2", "w1");
    commit_text_file(&jwt1, "a.txt", "hello\n", "add a.txt");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "pd2",
            "--issue",
            &j1,
            "--branch",
            &jbr1,
            "--json",
        ],
    );
    let (j2, jbr2, jwt2) = claim_next(&repo, "pd2", "w2");
    git_in(&jwt2, &["mv", "a.txt", "b.txt"]);
    git_in(&jwt2, &["commit", "-qm", "rename a.txt to b.txt"]);
    let jm2 = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "pd2",
            "--issue",
            &j2,
            "--branch",
            &jbr2,
            "--json",
        ],
    );
    assert_eq!(
        jm2.status.code(),
        Some(0),
        "renaming train-added file still changes 1 file vs base; stderr: {}",
        String::from_utf8_lossy(&jm2.stderr)
    );
}
