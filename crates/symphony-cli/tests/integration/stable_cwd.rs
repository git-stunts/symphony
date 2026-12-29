//! Regression tests ensuring `merge-to-train`, `reclaim`, and `cleanup` succeed
//! when invoked from inside a worktree that the command itself removes, while
//! `park` continues to resolve relative `--evidence` paths against the caller's cwd.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const STANDARD_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "source": { "repository": "example/demo", "roots": ["example/demo#10"] },
  "nodes": [
    { "id": "example/demo#1", "title": "Foundation API", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#2", "title": "Service layer", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#3", "title": "CLI flag", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#4", "title": "Integration", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/demo#1", "to": "example/demo#2" },
      { "from": "example/demo#2", "to": "example/demo#4" },
      { "from": "example/demo#3", "to": "example/demo#4" }
    ],
    "reduced": [
      { "from": "example/demo#1", "to": "example/demo#2" },
      { "from": "example/demo#2", "to": "example/demo#4" },
      { "from": "example/demo#3", "to": "example/demo#4" }
    ]
  },
  "frontier": ["example/demo#1", "example/demo#3"],
  "critical_path": ["example/demo#1", "example/demo#2", "example/demo#4"]
}"#;

const STANDARD_PLAN: &str = concat!(
    r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","ok":true,"error_codes":[],"artifact_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":1,"wave":0,"id":"example/demo#1","title":"Foundation API","status":"open","holds":[],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":2,"wave":0,"id":"example/demo#3","title":"CLI flag","status":"open","holds":[],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"wave":1,"id":"example/demo#2","title":"Service layer","status":"open","holds":[],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"wave":2,"id":"example/demo#4","title":"Integration","status":"open","holds":[],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
    "\n"
);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path =
            std::env::temp_dir().join(format!("symphony-stable-cwd-test-{label}-{pid}-{id}"));
        fs::create_dir_all(&path).expect("create temp dir");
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

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git should execute");
    assert!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn git_ref_exists(dir: &Path, reference: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["show-ref", "--verify", "--quiet", reference])
        .status()
        .expect("git show-ref should execute")
        .success()
}

fn git_locks_list(dir: &Path) -> String {
    let out = Command::new("git-locks")
        .current_dir(dir)
        .env("GIT_LOCKS_STORE", "self")
        .arg("list")
        .output()
        .expect("git-locks list should execute");
    assert!(
        out.status.success(),
        "git-locks list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn setup_repo(repo_dir: &Path) {
    fs::create_dir_all(repo_dir).expect("mkdir repo");
    run_git(repo_dir, &["init", "-q", "-b", "main"]);
    run_git(repo_dir, &["config", "user.name", "Symphony Test"]);
    run_git(
        repo_dir,
        &["config", "user.email", "symphony-test@example.invalid"],
    );
    fs::write(repo_dir.join("README.txt"), "initial\n").expect("write README");
    run_git(repo_dir, &["add", "README.txt"]);
    run_git(repo_dir, &["commit", "-qm", "initial commit"]);
}

fn commit_file_in_wt(wt: &Path, file: &str, content: &str, msg: &str) {
    fs::write(wt.join(file), format!("{content}\n")).expect("write file");
    run_git(wt, &["add", file]);
    run_git(wt, &["commit", "-qm", msg]);
}

fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_git-symphony"))
        .current_dir(cwd)
        .args(args)
        .env("SYMPHONY_NOW", "2026-12-28T00:00:00Z")
        .env("SYMPHONY_LOCK_TTL", "60")
        .env("SYMPHONY_LOCK_WAIT", "30")
        .env_remove("SYMPHONY_HOLDER")
        .env_remove("SYMPHONY_TRAIN_MAX")
        .output()
        .expect("git-symphony binary should execute")
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0, got {:?}; stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    parse_json(&text).expect("stdout must be valid JSON")
}

fn init_concert(tmp: &TempDir, concert_id: &str) -> (PathBuf, PathBuf, PathBuf) {
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    setup_repo(&repo);
    fs::write(&dag, STANDARD_DAG).expect("write dag");
    fs::write(&plan, STANDARD_PLAN).expect("write plan");

    let init_out = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            concert_id,
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--json",
        ],
    );
    let init_json = parse_stdout_json(&init_out);
    let train_wt = PathBuf::from(
        init_json
            .get("active_train")
            .and_then(|t| t.get("worktree"))
            .and_then(JsonValue::as_str)
            .expect("active_train.worktree"),
    );
    (repo, wt, train_wt)
}

#[test]
fn merge_to_train_succeeds_from_inside_removed_task_worktree() {
    // Oracle: commit 959fc2b — merge-to-train run from inside the clean task worktree
    // removes that worktree, exits 0 with valid JSON, and releases its git-locks keys.
    let tmp = TempDir::new("merge");
    let (repo, _wt, _train_wt) = init_concert(&tmp, "cwd1");

    let c1 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "cwd1",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    let wt1 = PathBuf::from(c1.get("worktree").and_then(JsonValue::as_str).unwrap());
    commit_file_in_wt(&wt1, "one.txt", "one", "implement #1");

    let merge_out = run_cli(
        &wt1,
        &[
            "merge-to-train",
            "--concert",
            "cwd1",
            "--issue",
            "1",
            "--json",
        ],
    );
    let merge_json = parse_stdout_json(&merge_out);
    assert_eq!(
        merge_json.get("event").and_then(JsonValue::as_str),
        Some("merge-to-train")
    );
    let unlocked: Vec<&str> = merge_json
        .get("newly_unlocked")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("id").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(unlocked, vec!["example/demo#2"]);
    assert!(!wt1.exists(), "boarded task worktree must be removed");
    assert_eq!(
        git_locks_list(&repo),
        "",
        "merge-to-train must release all git-locks keys"
    );
}

#[test]
fn park_resolves_relative_evidence_against_caller_cwd_inside_task_worktree() {
    // Oracle: commit 959fc2b — park preserves the worktree and resolves a relative
    // --evidence path against the caller's original working directory.
    let tmp = TempDir::new("park");
    let (repo, _wt, _train_wt) = init_concert(&tmp, "cwdp");

    let c1 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "cwdp",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    let wt1 = PathBuf::from(c1.get("worktree").and_then(JsonValue::as_str).unwrap());
    fs::write(wt1.join("evidence.log"), "relative evidence\n").expect("write evidence");

    let park_out = run_cli(
        &wt1,
        &[
            "park",
            "--concert",
            "cwdp",
            "--issue",
            "example/demo#1",
            "--kind",
            "blocked",
            "--reason",
            "wait",
            "--evidence",
            "evidence.log",
            "--json",
        ],
    );
    let park_json = parse_stdout_json(&park_out);
    let evidence = park_json
        .get("ticket")
        .and_then(|t| t.get("evidence"))
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    assert_eq!(evidence.trim(), "relative evidence");
    assert!(wt1.is_dir(), "park must keep the task worktree");
    assert_eq!(git_locks_list(&repo), "");
}

#[test]
fn reclaim_succeeds_from_inside_removed_claimed_worktree() {
    // Oracle: commit 959fc2b — reclaim run from inside the claimed task worktree
    // removes that worktree, preserves the branch, releases the claim and git-locks keys.
    let tmp = TempDir::new("reclaim");
    let (repo, _wt, _train_wt) = init_concert(&tmp, "cwdr");

    let c1 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "cwdr",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    let wt1 = PathBuf::from(c1.get("worktree").and_then(JsonValue::as_str).unwrap());

    let reclaim_out = run_cli(
        &wt1,
        &[
            "reclaim",
            "--concert",
            "cwdr",
            "--issue",
            "example/demo#1",
            "--json",
        ],
    );
    let reclaim_json = parse_stdout_json(&reclaim_out);
    assert_eq!(
        reclaim_json
            .get("branch_preserved")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert!(!wt1.exists(), "reclaimed worktree must be removed");
    assert!(
        !git_ref_exists(&repo, "refs/symphony/claims/q/example/demo/1"),
        "claim ref must be released"
    );
    assert_eq!(
        git_locks_list(&repo),
        "",
        "reclaim must release all git-locks keys"
    );
}

#[test]
fn cleanup_succeeds_from_inside_removed_train_worktree() {
    // Oracle: commit 959fc2b — cleanup run from inside the active train worktree
    // deletes the concert worktrees and refs, exits 0 with valid JSON, and releases locks.
    let tmp = TempDir::new("cleanup");
    let (repo, wt, train_wt) = init_concert(&tmp, "cwdc");

    let cleanup_out = run_cli(&train_wt, &["cleanup", "--concert", "cwdc", "--json"]);
    let cleanup_json = parse_stdout_json(&cleanup_out);
    assert_eq!(
        cleanup_json.get("cleaned").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert!(
        !git_ref_exists(&repo, "refs/symphony/concerts/cwdc/state"),
        "concert state ref must be deleted"
    );
    assert!(
        !wt.join("cwdc").exists(),
        "managed worktree root must be removed"
    );
    assert_eq!(
        git_locks_list(&repo),
        "",
        "cleanup must release all git-locks keys"
    );
}
