//! Black-box CLI integration tests for Issue #13: base-branch ancestry verification
//! inside `git symphony mark-landed`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_cli::adapters::{ClockAdapter, GitAdapter};
use symphony_core::json::{JsonValue, parse_json};
use symphony_core::model::{ConcertId, ConcertState};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW: &str = "2026-12-29T18:10:00Z";
const FIXED_NOW_2: &str = "2026-12-29T18:15:00Z";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-landed-{label}-{pid}-{id}"));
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
        .env("SYMPHONY_HOLDER", "landed-test")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "5");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("execute git-symphony")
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

fn run_git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("execute git")
}

fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = run_git(dir, args);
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

fn init_git_repo(dir: &Path, object_format: Option<&str>) {
    fs::create_dir_all(dir).expect("mkdir repo");
    let mut init = Command::new("git");
    init.args(["init", "-q", "-b", "main"]);
    if let Some(fmt) = object_format {
        init.arg(format!("--object-format={fmt}"));
    }
    assert!(init.arg(dir).status().expect("git init").success());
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
  "artifact_hash": "0000000000000000000000000000000000000000000000000000000000000013",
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
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01TESTPLAN0000000000000013","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"0000000000000000000000000000000000000000000000000000000000000013","frontier":["example/demo#1","example/demo#3"],"batch":["example/demo#1","example/demo#3"]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TESTPLAN0000000000000013","rank":1,"wave":0,"id":"example/demo#1","title":"Foundation API","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01TESTPLAN0000000000000013","rank":2,"wave":0,"id":"example/demo#3","title":"Independent CLI flag","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01TESTPLAN0000000000000013","wave":1,"id":"example/demo#2","title":"Service layer","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000004,"seq":5,"run":"01TESTPLAN0000000000000013","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
        "\n",
    );
    fs::write(&dag_path, dag).expect("write dag");
    fs::write(&plan_path, plan).expect("write plan");
    (dag_path, plan_path)
}

fn read_concert_state(repo: &Path, concert_id: &str) -> (String, ConcertState) {
    let clock = ClockAdapter::from_override(FIXED_NOW).expect("clock");
    let git = GitAdapter::discover(repo, clock).expect("git discover");
    let cid = ConcertId::parse(concert_id).expect("cid");
    let state_ref = cid.state_ref();
    let oid = git
        .ref_oid(&state_ref)
        .expect("ref_oid")
        .expect("state ref must exist");
    let raw = git
        .ref_read_json_required(&state_ref)
        .expect("read state json");
    let state = ConcertState::from_json_str(&raw).expect("parse state");
    (oid, state)
}

fn claim_and_board(
    repo: &Path,
    concert_id: &str,
    holder: &str,
    file: &str,
    body: &str,
) -> (String, String) {
    let claim = run_cli(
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
    assert_eq!(
        claim.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&claim)
    );
    let claim_json = parse_stdout_json(&claim);
    let issue = claim_json
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let wt = PathBuf::from(
        claim_json
            .get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    let branch = claim_json
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();

    commit_file(&wt, file, body, &format!("implement {issue}"));

    let board = run_cli(
        repo,
        &[
            "merge-to-train",
            "--concert",
            concert_id,
            "--issue",
            &issue,
            "--branch",
            &branch,
            "--json",
        ],
    );
    assert_eq!(
        board.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&board)
    );
    let board_json = parse_stdout_json(&board);
    let merge_sha = board_json
        .get("merge_sha")
        .and_then(JsonValue::as_str)
        .expect("merge_sha")
        .to_owned();
    (issue, merge_sha)
}

#[test]
fn mark_landed_succeeds_after_no_ff_merge_into_base_branch() {
    // Oracle: Issue #13 golden — git merge --no-ff train/<id>/a into main allows mark-landed exit 0.
    let tmp = TempDir::new("golden");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    let init = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "g1",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
            "--no-review-gate",
            "--json",
        ],
    );
    assert_eq!(init.status.code(), Some(0), "stderr: {}", stderr_str(&init));

    let (_i1, _sha1) = claim_and_board(&repo, "g1", "w1", "one.txt", "one\n");
    let (_i3, _sha3) = claim_and_board(&repo, "g1", "w2", "three.txt", "three\n");

    let flip = run_cli(&repo, &["flip-train", "--concert", "g1", "--json"]);
    assert_eq!(flip.status.code(), Some(0), "stderr: {}", stderr_str(&flip));

    run_git_ok(
        &repo,
        &["merge", "--no-ff", "-m", "land train a", "train/g1/a"],
    );

    let land = run_cli_with_env(
        &repo,
        &["mark-landed", "--concert", "g1", "--train", "a", "--json"],
        &[("SYMPHONY_NOW", FIXED_NOW_2)],
    );
    assert_eq!(land.status.code(), Some(0), "stderr: {}", stderr_str(&land));
    let json = parse_stdout_json(&land);
    assert_eq!(
        json.get("event").and_then(JsonValue::as_str),
        Some("mark-landed")
    );
    assert_eq!(json.get("train").and_then(JsonValue::as_str), Some("a"));

    let (_, st) = read_concert_state(&repo, "g1");
    assert_eq!(st.in_flight_trains.len(), 0);
    assert_eq!(st.landed_trains.len(), 1);
    assert_eq!(st.landed_trains[0].slug.as_str(), "a");
}

#[test]
fn mark_landed_refuses_unmerged_train_without_mutating_state() {
    // Oracle: Issue #13 acceptance + fuzz/stress — unmerged train exits 1, names all missing issues & SHAs,
    // and leaves state_ref OID, in_flight_trains, landed_trains, and epoch untouched.
    let tmp = TempDir::new("unmerged");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "u1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (i1, sha1) = claim_and_board(&repo, "u1", "w1", "one.txt", "one\n");
    let (i3, sha3) = claim_and_board(&repo, "u1", "w2", "three.txt", "three\n");
    assert_eq!(
        run_cli(&repo, &["flip-train", "--concert", "u1"])
            .status
            .code(),
        Some(0)
    );

    let (oid_before, state_before) = read_concert_state(&repo, "u1");

    let land = run_cli(&repo, &["mark-landed", "--concert", "u1", "--train", "a"]);
    assert_eq!(
        land.status.code(),
        Some(1),
        "unmerged train must fail closed with exit 1; stdout={}, stderr={}",
        stdout_str(&land),
        stderr_str(&land)
    );
    let err = stderr_str(&land);
    assert!(err.contains(&i1), "stderr should name {i1}: {err}");
    assert!(err.contains(&sha1), "stderr should name {sha1}: {err}");
    assert!(err.contains(&i3), "stderr should name {i3}: {err}");
    assert!(err.contains(&sha3), "stderr should name {sha3}: {err}");

    let (oid_after, state_after) = read_concert_state(&repo, "u1");
    assert_eq!(
        oid_after, oid_before,
        "state_ref OID must not mutate on refusal"
    );
    assert_eq!(state_after.in_flight_trains, state_before.in_flight_trains);
    assert_eq!(state_after.landed_trains, state_before.landed_trains);
    assert_eq!(state_after.epoch, state_before.epoch);
}

#[test]
fn mark_landed_refuses_when_boarded_commit_was_silently_dropped_from_rewritten_branch() {
    // Oracle: Issue #13 Baker Street V3 scenario — train branch rewritten to drop an earlier
    // boarded merge commit, then merged into main so naive tip ancestry passes, but recorded
    // merge_sha check MUST still refuse with exit 1 naming the dropped issue and SHA.
    let tmp = TempDir::new("dropped");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "d1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (i1, sha1) = claim_and_board(&repo, "d1", "w1", "one.txt", "one\n");
    let (i3, sha3) = claim_and_board(&repo, "d1", "w2", "three.txt", "three\n");
    assert_eq!(
        run_cli(&repo, &["flip-train", "--concert", "d1"])
            .status
            .code(),
        Some(0)
    );

    // Scenario A: merge only the first commit (sha1) into main, leaving sha3 absent from main.
    run_git_ok(&repo, &["merge", "--no-ff", "-m", "partial land", &sha1]);
    let (oid_before, state_before) = read_concert_state(&repo, "d1");

    let partial = run_cli(&repo, &["mark-landed", "--concert", "d1", "--train", "a"]);
    assert_eq!(
        partial.status.code(),
        Some(1),
        "stderr: {}",
        stderr_str(&partial)
    );
    let partial_err = stderr_str(&partial);
    assert!(
        partial_err.contains(&i3) && partial_err.contains(&sha3),
        "partial land must name missing {i3} and {sha3}: {partial_err}"
    );
    assert!(
        !partial_err.contains(&sha1),
        "already-merged {sha1} should not be listed as missing: {partial_err}"
    );

    // Scenario B: rewrite train/d1/a to drop sha1/sha3 lineage and merge the rewritten branch into main,
    // proving a naive train-tip ancestry check cannot be fooled.
    let train_a_wt = wt.join("d1").join("train-a");
    let base_sha = run_git_ok(&repo, &["rev-parse", "main~1"]);
    run_git_ok(&train_a_wt, &["reset", "--hard", &base_sha]);
    commit_file(
        &train_a_wt,
        "rewritten.txt",
        "rewritten\n",
        "rewritten train dropping #3",
    );
    run_git_ok(
        &repo,
        &[
            "merge",
            "--no-ff",
            "-m",
            "merge rewritten train a",
            "train/d1/a",
        ],
    );

    let rewritten = run_cli(&repo, &["mark-landed", "--concert", "d1", "--train", "a"]);
    assert_eq!(
        rewritten.status.code(),
        Some(1),
        "rewritten train tip merged to main must still refuse when boarded merge_sha is missing"
    );
    let rewritten_err = stderr_str(&rewritten);
    assert!(
        rewritten_err.contains(&i3) && rewritten_err.contains(&sha3),
        "rewritten refusal must name dropped {i3} and {sha3}: {rewritten_err}"
    );

    let (oid_after, state_after) = read_concert_state(&repo, "d1");
    assert_eq!(oid_after, oid_before);
    assert_eq!(state_after.epoch, state_before.epoch);
    assert_eq!(state_after.landed_trains.len(), 0);
    // Also verify i1 is non-empty and not falsely reported missing.
    assert_ne!(i1, "");
}

#[test]
fn mark_landed_ignores_ejected_issue_absent_from_base_branch() {
    // Oracle: Issue #13 acceptance — ejected issues removed from train_issues[slug] and listed in
    // ejected_tasks do not block mark-landed even when their reverted merge_sha is absent from main.
    let tmp = TempDir::new("ejected");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "e1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    // Board #1 (sha1) first, then #3 (sha3), then eject #3 so #3's merge_sha sits AFTER #1
    // and can be completely absent from main while #1 IS merged into main.
    let (_i1, sha1) = claim_and_board(&repo, "e1", "w1", "one.txt", "one\n");
    let (i3, sha3) = claim_and_board(&repo, "e1", "w2", "three.txt", "three\n");

    let ej = run_cli(
        &repo,
        &[
            "eject",
            "--concert",
            "e1",
            "--train",
            "a",
            "--issue",
            &i3,
            "--merge-sha",
            &sha3,
            "--reason",
            "broken flag",
        ],
    );
    assert_eq!(ej.status.code(), Some(0), "stderr: {}", stderr_str(&ej));

    // Merge ONLY sha1 into main; sha3 is strictly NOT an ancestor of main!
    run_git_ok(
        &repo,
        &["merge", "--no-ff", "-m", "land non-ejected #1", &sha1],
    );
    let is_anc = run_git(&repo, &["merge-base", "--is-ancestor", &sha3, "main"]);
    assert_eq!(
        is_anc.status.code(),
        Some(1),
        "ejected merge_sha must be absent from main for this test"
    );

    let land = run_cli(
        &repo,
        &["mark-landed", "--concert", "e1", "--train", "a", "--json"],
    );
    assert_eq!(land.status.code(), Some(0), "stderr: {}", stderr_str(&land));
    let (_, st) = read_concert_state(&repo, "e1");
    assert_eq!(st.ejected_tasks.len(), 1);
    assert_eq!(st.landed_trains.len(), 1);
}

fn setup_origin_remote_repo(tmp: &TempDir) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let bare = tmp.path().join("origin.git");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let pusher = tmp.path().join("pusher");

    fs::create_dir_all(&bare).expect("mkdir bare");
    assert!(
        Command::new("git")
            .args(["init", "-q", "--bare", "-b", "main"])
            .arg(&bare)
            .status()
            .expect("git init bare")
            .success()
    );
    init_git_repo(&repo, None);
    run_git_ok(&repo, &["remote", "add", "origin", &bare.to_string_lossy()]);
    run_git_ok(&repo, &["push", "-q", "-u", "origin", "main"]);

    assert!(
        Command::new("git")
            .args(["clone", "-q"])
            .arg(&bare)
            .arg(&pusher)
            .status()
            .expect("git clone")
            .success()
    );
    run_git_ok(&pusher, &["config", "user.name", "symphony-test"]);
    run_git_ok(
        &pusher,
        &["config", "user.email", "symphony-test@example.invalid"],
    );
    (bare, repo, wt, pusher)
}

#[test]
fn mark_landed_accepts_explicit_base_ref_for_remote_tracking_ref() {
    // Oracle: Issue #13 edges — explicit --base-ref pointing to origin/main succeeds when
    // local main is stale, while omitting --base-ref refuses against stale local main.
    let tmp = TempDir::new("explicit-base-ref");
    let (_bare, repo, wt, pusher) = setup_origin_remote_repo(&tmp);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "r1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (_i1, _sha1) = claim_and_board(&repo, "r1", "w1", "one.txt", "one\n");
    assert_eq!(
        run_cli(&repo, &["flip-train", "--concert", "r1"])
            .status
            .code(),
        Some(0)
    );

    run_git_ok(&repo, &["push", "-q", "origin", "train/r1/a"]);
    run_git_ok(&pusher, &["fetch", "-q", "origin"]);
    run_git_ok(
        &pusher,
        &[
            "merge",
            "--no-ff",
            "-m",
            "PR merge train a",
            "origin/train/r1/a",
        ],
    );
    run_git_ok(&pusher, &["push", "-q", "origin", "main"]);
    run_git_ok(&repo, &["fetch", "-q", "origin", "main"]);

    let stale_local = run_cli(&repo, &["mark-landed", "--concert", "r1", "--train", "a"]);
    assert_eq!(
        stale_local.status.code(),
        Some(1),
        "stale local main must refuse without --base-ref"
    );

    let with_base_ref = run_cli(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "r1",
            "--train",
            "a",
            "--base-ref",
            "origin/main",
            "--json",
        ],
    );
    assert_eq!(
        with_base_ref.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&with_base_ref)
    );
}

#[test]
fn mark_landed_falls_back_to_origin_base_branch_when_local_branch_absent() {
    // Oracle: Issue #13 scope — defaults to origin/<base_branch> when local base_branch is absent.
    let tmp = TempDir::new("origin-fallback");
    let (_bare, repo, wt, pusher) = setup_origin_remote_repo(&tmp);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "r2",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (_i1, _sha1) = claim_and_board(&repo, "r2", "w1", "one.txt", "one\n");
    run_git_ok(&repo, &["push", "-q", "origin", "train/r2/a"]);
    run_git_ok(&pusher, &["fetch", "-q", "origin"]);
    run_git_ok(
        &pusher,
        &[
            "merge",
            "--no-ff",
            "-m",
            "PR merge train a",
            "origin/train/r2/a",
        ],
    );
    run_git_ok(&pusher, &["push", "-q", "origin", "main"]);
    run_git_ok(&repo, &["fetch", "-q", "origin", "main"]);
    run_git_ok(&repo, &["checkout", "-q", "--detach", "HEAD"]);
    run_git_ok(&repo, &["branch", "-D", "main"]);

    let fallback = run_cli(
        &repo,
        &["mark-landed", "--concert", "r2", "--train", "a", "--json"],
    );
    assert_eq!(
        fallback.status.code(),
        Some(0),
        "expected fallback to origin/main when local main is absent; stderr: {}",
        stderr_str(&fallback)
    );
}

#[test]
fn mark_landed_adopted_train_with_null_merge_sha_checks_train_branch_tip() {
    // Oracle: Issue #13 edges — legacy adopted entry with merge_sha: null falls back to
    // checking refs/heads/<train_branch> ancestry on base_branch.
    let tmp = TempDir::new("adopted-null-sha");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    // Create a pre-existing train branch with a commit ahead of main.
    run_git_ok(&repo, &["checkout", "-q", "-b", "train/ad1/legacy"]);
    let tip_sha = commit_file(
        &repo,
        "legacy.txt",
        "legacy work\n",
        "legacy adopted commit",
    );
    run_git_ok(&repo, &["checkout", "-q", "main"]);

    let init = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "ad1",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
            "--adopt-train",
            "train/ad1/legacy",
            "--boarded",
            "1",
            "--no-review-gate",
            "--json",
        ],
    );
    assert_eq!(init.status.code(), Some(0), "stderr: {}", stderr_str(&init));

    let (oid_before, state_before) = read_concert_state(&repo, "ad1");
    assert_eq!(state_before.train_issues["legacy"][0].merge_sha, None);

    // Before merging train/ad1/legacy into main -> refused with exit 1 naming issue + branch tip.
    let unmerged = run_cli(
        &repo,
        &["mark-landed", "--concert", "ad1", "--train", "legacy"],
    );
    assert_eq!(
        unmerged.status.code(),
        Some(1),
        "unmerged adopted train must fail with exit 1; stderr: {}",
        stderr_str(&unmerged)
    );
    let err = stderr_str(&unmerged);
    assert!(
        err.contains("example/demo#1"),
        "stderr must name adopted issue: {err}"
    );
    assert!(
        err.contains(&tip_sha) || err.contains("refs/heads/train/ad1/legacy"),
        "stderr must reference train tip SHA or branch: {err}"
    );
    let (oid_after, _) = read_concert_state(&repo, "ad1");
    assert_eq!(oid_after, oid_before);

    // After merging train/ad1/legacy into main -> succeeds with exit 0!
    run_git_ok(
        &repo,
        &[
            "merge",
            "--no-ff",
            "-m",
            "land adopted train",
            "train/ad1/legacy",
        ],
    );
    let merged = run_cli(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "ad1",
            "--train",
            "legacy",
            "--json",
        ],
    );
    assert_eq!(
        merged.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&merged)
    );
}

#[test]
fn mark_landed_help_and_invalid_base_ref_fail_closed() {
    // Oracle: Issue #13 docs/contract — --help documents --base-ref; invalid usage exits 2;
    // unresolvable --base-ref exits 1 without mutating state.
    let tmp = TempDir::new("invalid-base-ref");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "v1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let help = run_cli(&repo, &["mark-landed", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(
        stdout_str(&help).contains("--base-ref <ref>"),
        "mark-landed --help must document --base-ref <ref>: {}",
        stdout_str(&help)
    );

    let empty_val = run_cli(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "v1",
            "--train",
            "a",
            "--base-ref",
            "",
        ],
    );
    assert_eq!(empty_val.status.code(), Some(2));

    let missing_val = run_cli(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "v1",
            "--train",
            "a",
            "--base-ref",
        ],
    );
    assert_eq!(missing_val.status.code(), Some(2));

    let (oid_before, _) = read_concert_state(&repo, "v1");
    let bad_ref = run_cli(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "v1",
            "--train",
            "a",
            "--base-ref",
            "refs/heads/does-not-exist",
        ],
    );
    assert_eq!(bad_ref.status.code(), Some(1));
    let (oid_after, _) = read_concert_state(&repo, "v1");
    assert_eq!(oid_after, oid_before);
}

#[test]
fn mark_landed_verifies_ancestry_in_sha256_repository() {
    // Oracle: SHA-256 repository parity for Issue #13 ancestry check.
    let tmp = TempDir::new("sha256");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, Some("sha256"));
    let (dag, plan) = write_dag_and_plan(tmp.path());

    assert_eq!(
        run_cli(
            &repo,
            &[
                "init",
                "--concert",
                "s1",
                "--dag-file",
                &dag.to_string_lossy(),
                "--plan-file",
                &plan.to_string_lossy(),
                "--worktrees",
                &wt.to_string_lossy(),
                "--no-review-gate",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let (i1, sha1) = claim_and_board(&repo, "s1", "w1", "one.txt", "one\n");
    assert_eq!(sha1.len(), 64, "expected 64-char SHA-256 merge_sha");

    let unmerged = run_cli(&repo, &["mark-landed", "--concert", "s1", "--train", "a"]);
    assert_eq!(unmerged.status.code(), Some(1));
    let err = stderr_str(&unmerged);
    assert!(err.contains(&i1) && err.contains(&sha1), "stderr: {err}");

    run_git_ok(
        &repo,
        &[
            "merge",
            "--no-ff",
            "-m",
            "land sha256 train a",
            "train/s1/a",
        ],
    );
    let merged = run_cli(
        &repo,
        &["mark-landed", "--concert", "s1", "--train", "a", "--json"],
    );
    assert_eq!(
        merged.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&merged)
    );
}
