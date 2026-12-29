//! Black-box CLI integration tests for Issue #14: concert-level `--verify-cmd`
//! pre-boarding verification gate in `git symphony merge-to-train`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use symphony_cli::adapters::{ClockAdapter, GitAdapter, LockAdapter, LockConfig, LockRequest};
use symphony_core::json::{JsonValue, parse_json};
use symphony_core::model::{ConcertId, ConcertState};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW: &str = "2026-12-29T18:30:00Z";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-verify-{label}-{pid}-{id}"));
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

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_git-symphony")
}

fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    run_cli_with_env(cwd, args, &[("SYMPHONY_NOW", FIXED_NOW)])
}

fn run_cli_with_env(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(cli_bin());
    cmd.current_dir(cwd)
        .args(args)
        .env("SYMPHONY_HOLDER", "verify-test")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "10");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("execute git-symphony")
}

fn spawn_cli(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> std::process::Child {
    let mut cmd = Command::new(cli_bin());
    cmd.current_dir(cwd)
        .args(args)
        .env("SYMPHONY_NOW", FIXED_NOW)
        .env("SYMPHONY_HOLDER", "verify-test")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "10")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.spawn().expect("spawn git-symphony")
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    let text = stdout_str(out);
    parse_json(&text).expect("stdout must contain valid JSON")
}

fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("execute git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        stdout_str(&out),
        stderr_str(&out)
    );
    stdout_str(&out).trim().to_owned()
}

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("mkdir repo");
    assert!(
        Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(dir)
            .status()
            .expect("git init")
            .success()
    );
    run_git_ok(dir, &["config", "user.name", "symphony-test"]);
    run_git_ok(
        dir,
        &["config", "user.email", "symphony-test@example.invalid"],
    );
    fs::write(dir.join("README.txt"), "seed\n").expect("write README");
    run_git_ok(dir, &["add", "README.txt"]);
    run_git_ok(dir, &["commit", "-qm", "initial commit"]);
}

fn commit_file(wt: &Path, file: &str, contents: &str, msg: &str) -> String {
    fs::write(wt.join(file), contents).expect("write file");
    run_git_ok(wt, &["add", "--", file]);
    run_git_ok(wt, &["commit", "-qm", msg]);
    run_git_ok(wt, &["rev-parse", "HEAD"])
}

fn write_dag_and_plan(dir: &Path) -> (PathBuf, PathBuf) {
    let dag_path = dir.join("dag.json");
    let plan_path = dir.join("plan.jsonl");
    let dag = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "0000000000000000000000000000000000000000000000000000000000000014",
  "source": { "repository": "example/demo", "roots": [] },
  "nodes": [
    { "id": "example/demo#1", "title": "Foundation API", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#3", "title": "Independent CLI flag", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#2", "title": "Service layer", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [{ "from": "example/demo#1", "to": "example/demo#2" }],
    "reduced": [{ "from": "example/demo#1", "to": "example/demo#2" }],
    "redundant": [],
    "completed": []
  },
  "waves": [
    { "wave": 0, "label": "Wave 0", "ids": ["example/demo#1", "example/demo#3"] },
    { "wave": 1, "label": "Wave 1", "ids": ["example/demo#2"] }
  ],
  "frontier": ["example/demo#1", "example/demo#3"],
  "critical_path": ["example/demo#1", "example/demo#2"]
}"#;
    let plan = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01TESTPLAN0000000000000014","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"0000000000000000000000000000000000000000000000000000000000000014","frontier":["example/demo#1","example/demo#3"],"batch":["example/demo#1","example/demo#3"]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TESTPLAN0000000000000014","rank":1,"wave":0,"id":"example/demo#1","title":"Foundation API","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01TESTPLAN0000000000000014","rank":2,"wave":0,"id":"example/demo#3","title":"Independent CLI flag","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01TESTPLAN0000000000000014","wave":1,"id":"example/demo#2","title":"Service layer","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000004,"seq":5,"run":"01TESTPLAN0000000000000014","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
        "\n",
    );
    fs::write(&dag_path, dag).expect("write dag");
    fs::write(&plan_path, plan).expect("write plan");
    (dag_path, plan_path)
}

fn read_state(repo: &Path, concert_id: &str) -> (String, ConcertState) {
    let clock = ClockAdapter::from_override(FIXED_NOW).expect("clock");
    let git = GitAdapter::discover(repo, clock).expect("git discover");
    let cid = ConcertId::parse(concert_id).expect("cid");
    let state_ref = cid.state_ref();
    let oid = git
        .ref_oid(&state_ref)
        .expect("ref_oid")
        .expect("state ref must exist");
    let raw = git.ref_read_json_required(&state_ref).expect("read state");
    let state = ConcertState::from_json_str(&raw).expect("parse state");
    (oid, state)
}

fn claim_task(repo: &Path, concert_id: &str, holder: &str) -> (String, PathBuf, String, String) {
    let out = run_cli(
        repo,
        &[
            "claim-next",
            "--concert",
            concert_id,
            "--holder",
            holder,
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let json = parse_stdout_json(&out);
    let issue = json
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let wt = PathBuf::from(
        json.get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    let branch = json
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();
    let claim_ref = json
        .get("claim_ref")
        .and_then(JsonValue::as_str)
        .expect("claim_ref")
        .to_owned();
    (issue, wt, branch, claim_ref)
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    path.is_file()
}

#[test]
fn init_help_documents_verify_cmd_persists_state_and_rejects_empty_value() {
    // Oracle: Issue #14 Scope + Acceptance — init --help documents --verify-cmd;
    // init --verify-cmd "<cmd>" stores verify_cmd in concert state; empty value fails with exit 2.
    let tmp = TempDir::new("init");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    let help = run_cli(&repo, &["init", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(
        stdout_str(&help).contains("--verify-cmd <cmd>"),
        "init --help must document --verify-cmd <cmd>: {}",
        stdout_str(&help)
    );

    let empty = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "badv",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
            "--verify-cmd",
            "   ",
        ],
    );
    assert_eq!(empty.status.code(), Some(2));

    let ok = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "vc1",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
            "--verify-cmd",
            "test -f ok.txt",
            "--json",
        ],
    );
    assert_eq!(ok.status.code(), Some(0), "stderr: {}", stderr_str(&ok));

    let raw_state = run_git_ok(
        &repo,
        &["show", "refs/symphony/concerts/vc1/state:payload.json"],
    );
    let state_json = parse_json(&raw_state).expect("valid state json");
    assert_eq!(
        state_json.get("verify_cmd").and_then(JsonValue::as_str),
        Some("test -f ok.txt")
    );

    let st_out = run_cli(&repo, &["status", "--concert", "vc1", "--json"]);
    assert_eq!(st_out.status.code(), Some(0));
    let st_json = parse_stdout_json(&st_out);
    assert_eq!(
        st_json.get("verify_cmd").and_then(JsonValue::as_str),
        Some("test -f ok.txt")
    );
}

#[test]
fn merge_to_train_runs_verify_cmd_allows_pass_and_refuses_failure_with_exact_exit_code() {
    // Oracle: Issue #14 Golden + Known failure modes — passing verify_cmd allows boarding
    // (keeping --json stdout clean even when verify_cmd prints to stdout); failing verify_cmd
    // refuses with exit 1, surfaces exact failing exit code, and leaves claim/branch/train untouched.
    let tmp = TempDir::new("golden");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    let verify_script = "echo 'noisy verify stdout'; if test -f ok.txt; then exit 0; else echo 'missing ok.txt' >&2; exit 42; fi";
    let init = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "vg1",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
            "--verify-cmd",
            verify_script,
        ],
    );
    assert_eq!(init.status.code(), Some(0), "stderr: {}", stderr_str(&init));

    let (issue, task_wt, branch, claim_ref) = claim_task(&repo, "vg1", "w1");
    commit_file(&task_wt, "other.txt", "not ok\n", "missing ok.txt");

    let (oid_before, state_before) = read_state(&repo, "vg1");
    let train_before = run_git_ok(&repo, &["rev-parse", "refs/heads/train/vg1/a"]);

    let fail = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vg1",
            "--issue",
            &issue,
            "--branch",
            &branch,
        ],
    );
    assert_eq!(
        fail.status.code(),
        Some(1),
        "failing verify_cmd must exit 1; stdout={}, stderr={}",
        stdout_str(&fail),
        stderr_str(&fail)
    );
    let err = stderr_str(&fail);
    assert!(
        err.contains("42"),
        "stderr must surface exact exit code 42: {err}"
    );
    assert!(
        err.contains("missing ok.txt"),
        "stderr must include failing verify output: {err}"
    );

    let (oid_after, state_after) = read_state(&repo, "vg1");
    assert_eq!(oid_after, oid_before, "state ref must remain untouched");
    assert_eq!(state_after.epoch, state_before.epoch);
    assert_eq!(
        run_git_ok(&repo, &["rev-parse", "refs/heads/train/vg1/a"]),
        train_before,
        "train branch must remain untouched"
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["show-ref", "--verify", "--quiet", &claim_ref])
            .status()
            .expect("show-ref")
            .success(),
        "claim ref must remain preserved"
    );
    assert!(task_wt.is_dir(), "task worktree must remain preserved");

    // Now commit ok.txt and verify boarding succeeds with clean JSON stdout.
    commit_file(&task_wt, "ok.txt", "all good\n", "add ok.txt");
    let pass = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vg1",
            "--issue",
            &issue,
            "--branch",
            &branch,
            "--json",
        ],
    );
    assert_eq!(pass.status.code(), Some(0), "stderr: {}", stderr_str(&pass));
    let pass_json = parse_stdout_json(&pass);
    assert_eq!(
        pass_json.get("event").and_then(JsonValue::as_str),
        Some("merge-to-train")
    );
    assert_eq!(
        pass_json.get("issue").and_then(JsonValue::as_str),
        Some(issue.as_str())
    );
}

#[test]
fn merge_to_train_refuses_dirty_task_worktree_before_running_verify_cmd() {
    // Oracle: Issue #14 Acceptance + Edges — uncommitted tracked or untracked changes in task
    // worktree fail closed with exit 1 so verify_cmd only validates committed bytes.
    let tmp = TempDir::new("dirty");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let ran_marker = tmp.path().join("verify_ran.marker");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    let cmd = format!(
        "printf ran > '{}' && test -f ok.txt",
        ran_marker.to_string_lossy()
    );
    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "vd1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--verify-cmd",
                &cmd,
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (issue, task_wt, branch, _claim_ref) = claim_task(&repo, "vd1", "w1");
    commit_file(&task_wt, "base.txt", "base\n", "base commit");

    // 1. Untracked ok.txt must be refused BEFORE verify_cmd runs.
    fs::write(task_wt.join("ok.txt"), "uncommitted\n").expect("write untracked ok.txt");
    let dirty_untracked = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vd1",
            "--issue",
            &issue,
            "--branch",
            &branch,
        ],
    );
    assert_eq!(
        dirty_untracked.status.code(),
        Some(1),
        "untracked ok.txt must refuse boarding; stderr={}",
        stderr_str(&dirty_untracked)
    );
    assert!(
        !ran_marker.exists(),
        "verify_cmd must not execute on dirty worktree"
    );

    // 2. Tracked modification after committing ok.txt must also be refused.
    commit_file(&task_wt, "ok.txt", "committed\n", "commit ok.txt");
    fs::write(task_wt.join("ok.txt"), "modified uncommitted\n").expect("modify ok.txt");
    let dirty_tracked = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vd1",
            "--issue",
            &issue,
            "--branch",
            &branch,
        ],
    );
    assert_eq!(
        dirty_tracked.status.code(),
        Some(1),
        "dirty tracked file must refuse boarding; stderr={}",
        stderr_str(&dirty_tracked)
    );
    assert!(
        !ran_marker.exists(),
        "verify_cmd must not execute on modified tracked worktree"
    );
}

#[test]
fn merge_to_train_refuses_when_verify_cmd_leaves_uncommitted_mutations() {
    // Oracle: Issue #14 Known failure modes — verify_cmd mutating files inside task worktree
    // is caught by post-verify cleanliness check.
    let tmp = TempDir::new("mutating");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "vm1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--verify-cmd",
                "printf 'mutated' > leftover.tmp",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (issue, task_wt, branch, _claim_ref) = claim_task(&repo, "vm1", "w1");
    commit_file(&task_wt, "work.txt", "work\n", "commit work");

    let out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vm1",
            "--issue",
            &issue,
            "--branch",
            &branch,
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "verify_cmd leaving uncommitted files must refuse boarding; stderr={}",
        stderr_str(&out)
    );
    assert!(
        stderr_str(&out).contains("leftover.tmp") || stderr_str(&out).contains("uncommitted"),
        "stderr should diagnose post-verify dirty worktree: {}",
        stderr_str(&out)
    );
}

fn advance_branch_tip_atomically(repo: &Path, branch: &str, expected_tip: &str) -> String {
    let tree = run_git_ok(repo, &["rev-parse", &format!("{expected_tip}^{{tree}}")]);
    let new_tip = run_git_ok(
        repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            expected_tip,
            "-m",
            "post-verify commit",
        ],
    );
    run_git_ok(
        repo,
        &[
            "update-ref",
            &format!("refs/heads/{branch}"),
            &new_tip,
            expected_tip,
        ],
    );
    new_tip
}

#[test]
fn merge_to_train_runs_verify_outside_lock_and_refuses_moved_tip_under_lock() {
    // Oracle: Issue #14 Acceptance + Edges — verify_cmd runs outside git-locks; if a commit
    // advances the task branch between verify completion and lock acquisition, locked_merge_to_train
    // detects the tip mismatch and refuses with exit 1 without merging.
    let tmp = TempDir::new("tip-moved");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let verify_done = tmp.path().join("verify_done");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    let verify_cmd = format!("printf done > '{}'", verify_done.to_string_lossy());
    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "vt1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--verify-cmd",
                &verify_cmd,
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (issue, task_wt, branch, _claim_ref) = claim_task(&repo, "vt1", "w1");
    let tip1 = commit_file(&task_wt, "v1.txt", "first\n", "verified commit");
    let train_before = run_git_ok(&repo, &["rev-parse", "refs/heads/train/vt1/a"]);

    // Acquire the concert state lock BEFORE spawning merge-to-train!
    let locks = LockAdapter::new(
        &repo,
        LockConfig {
            holder: String::from("test-blocker"),
            ttl_seconds: 30,
            wait_seconds: 10,
        },
    );
    let lock_req = LockRequest {
        note: String::from("hold lock while verify_cmd runs"),
        keys: vec![String::from("symphony/concerts/vt1/state")],
    };

    let (child, tip2) = locks
        .with_lock(&lock_req, |_guard| {
            let child = spawn_cli(
                &repo,
                &[
                    "merge-to-train",
                    "--concert",
                    "vt1",
                    "--issue",
                    &issue,
                    "--branch",
                    &branch,
                ],
                &[],
            );
            assert!(
                wait_for_file(&verify_done, Duration::from_secs(8)),
                "verify_cmd MUST execute outside git-locks while state lock is held"
            );
            // Atomically advance refs/heads/<branch> via commit-tree + update-ref while
            // merge-to-train is blocked waiting for git-locks (without dirtying task_wt).
            let tip2 = advance_branch_tip_atomically(&repo, &branch, &tip1);
            Ok::<_, ()>((child, tip2))
        })
        .expect("lock acquisition failed")
        .expect("inner ok");

    let out = child.wait_with_output().expect("wait merge-to-train");
    assert_eq!(
        out.status.code(),
        Some(1),
        "moved tip between verify and lock must refuse with exit 1; stdout={}, stderr={}",
        stdout_str(&out),
        stderr_str(&out)
    );
    let err = stderr_str(&out);
    assert!(
        err.contains(&tip1),
        "stderr must name verified tip {tip1}: {err}"
    );
    assert!(
        err.contains(&tip2),
        "stderr must name current tip {tip2}: {err}"
    );
    assert_eq!(
        run_git_ok(&repo, &["rev-parse", "refs/heads/train/vt1/a"]),
        train_before,
        "train branch must not be mutated on tip mismatch"
    );
}

#[test]
fn two_workers_verify_concurrently_without_blocking_git_locks() {
    // Oracle: Issue #14 Fuzz & stress — two workers running merge-to-train concurrently must
    // both enter verify_cmd simultaneously (proving non-blocking parallel verification) and
    // serialize cleanly during the fast Git merge.
    let tmp = TempDir::new("concurrent");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let barrier = tmp.path().join("barrier");
    fs::create_dir_all(&barrier).expect("mkdir barrier");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    // Barrier verify_cmd: touch own marker and wait until BOTH markers appear (deadlocks if serialized!).
    let barrier_s = barrier.to_string_lossy();
    let verify_cmd = format!(
        "me='{barrier_s}/'\"$(basename \"$PWD\")\".started; : >\"$me\"; \
         i=0; while [ $i -lt 200 ]; do \
           count=$(set -- '{barrier_s}'/*.started; printf '%s' \"$#\"); \
           if [ \"$count\" -ge 2 ]; then exit 0; fi; \
           sleep 0.02; i=$((i + 1)); \
         done; echo 'concurrent barrier timed out' >&2; exit 9"
    );

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "vc2",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--verify-cmd",
                &verify_cmd,
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (i1, wt1, br1, _) = claim_task(&repo, "vc2", "w1");
    let (i3, wt3, br3, _) = claim_task(&repo, "vc2", "w2");
    commit_file(&wt1, "one.txt", "one\n", "implement #1");
    commit_file(&wt3, "three.txt", "three\n", "implement #3");

    let c1 = spawn_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vc2",
            "--issue",
            &i1,
            "--branch",
            &br1,
            "--json",
        ],
        &[("SYMPHONY_HOLDER", "w1")],
    );
    let c3 = spawn_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "vc2",
            "--issue",
            &i3,
            "--branch",
            &br3,
            "--json",
        ],
        &[("SYMPHONY_HOLDER", "w2")],
    );

    let o1 = c1.wait_with_output().expect("wait w1");
    let o3 = c3.wait_with_output().expect("wait w2");
    assert_eq!(
        o1.status.code(),
        Some(0),
        "worker 1 failed; stdout={}, stderr={}",
        stdout_str(&o1),
        stderr_str(&o1)
    );
    assert_eq!(
        o3.status.code(),
        Some(0),
        "worker 2 failed; stdout={}, stderr={}",
        stdout_str(&o3),
        stderr_str(&o3)
    );

    let (_, st) = read_state(&repo, "vc2");
    assert_eq!(st.merged_tasks.len(), 2);
}

#[test]
fn refresh_dag_preserves_operator_verify_cmd() {
    // Oracle: Issue #14 Security (Taskalisk Doctrine 9) — verify_cmd comes strictly from init
    // CLI flags and is preserved across refresh-dag without reading DAG JSON.
    let tmp = TempDir::new("refresh");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "vr1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--verify-cmd",
                "test -f README.txt",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let refresh = run_cli(
        &repo,
        &[
            "refresh-dag",
            "--concert",
            "vr1",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
        ],
    );
    assert_eq!(
        refresh.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&refresh)
    );

    let raw_state = run_git_ok(
        &repo,
        &["show", "refs/symphony/concerts/vr1/state:payload.json"],
    );
    let state_json = parse_json(&raw_state).expect("valid state json");
    assert_eq!(
        state_json.get("verify_cmd").and_then(JsonValue::as_str),
        Some("test -f README.txt")
    );
}
