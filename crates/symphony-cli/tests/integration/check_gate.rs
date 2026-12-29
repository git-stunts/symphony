//! Black-box CLI integration tests for Issue #15: `git symphony check-gate`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW: &str = "2026-12-29T19:00:00Z";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-gate-{label}-{pid}-{id}"));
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
        .env("SYMPHONY_HOLDER", "gate-test")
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

fn refusal_codes(json: &JsonValue) -> Vec<String> {
    json.get("refusals")
        .and_then(JsonValue::as_array)
        .expect("refusals array")
        .iter()
        .map(|item| {
            item.get("code")
                .and_then(JsonValue::as_str)
                .expect("refusal code")
                .to_owned()
        })
        .collect()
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
  "artifact_hash": "0000000000000000000000000000000000000000000000000000000000000015",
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
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01TESTPLAN0000000000000015","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"0000000000000000000000000000000000000000000000000000000000000015","frontier":["example/demo#1","example/demo#3"],"batch":["example/demo#1","example/demo#3"]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TESTPLAN0000000000000015","rank":1,"wave":0,"id":"example/demo#1","title":"Foundation API","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01TESTPLAN0000000000000015","rank":2,"wave":0,"id":"example/demo#3","title":"Independent CLI flag","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01TESTPLAN0000000000000015","wave":1,"id":"example/demo#2","title":"Service layer","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000004,"seq":5,"run":"01TESTPLAN0000000000000015","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
        "\n",
    );
    fs::write(&dag_path, dag).expect("write dag");
    fs::write(&plan_path, plan).expect("write plan");
    (dag_path, plan_path)
}

fn init_concert(tmp: &TempDir, cid: &str, object_format: Option<&str>) -> (PathBuf, PathBuf) {
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, object_format);
    let (dag, plan) = write_dag_and_plan(tmp.path());
    let init = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            cid,
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
        ],
    );
    assert_eq!(init.status.code(), Some(0), "stderr: {}", stderr_str(&init));
    (repo, wt)
}

fn claim_and_board(repo: &Path, cid: &str, holder: &str, file: &str) -> (String, String) {
    let claim = run_cli(
        repo,
        &["claim-next", "--concert", cid, "--holder", holder, "--json"],
    );
    assert_eq!(
        claim.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&claim)
    );
    let cj = parse_stdout_json(&claim);
    let issue = cj
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let wt = PathBuf::from(
        cj.get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    let branch = cj
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();
    commit_file(&wt, file, "content\n", &format!("implement {issue}"));
    let board = run_cli(
        repo,
        &[
            "merge-to-train",
            "--concert",
            cid,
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
    let sha = parse_stdout_json(&board)
        .get("merge_sha")
        .and_then(JsonValue::as_str)
        .expect("merge_sha")
        .to_owned();
    (issue, sha)
}

fn record_review(repo: &Path, cid: &str, train: &str, reviewer: &str, verdict: &str, sha: &str) {
    let out = run_cli(
        repo,
        &[
            "record-review",
            "--concert",
            cid,
            "--train",
            train,
            "--reviewer",
            reviewer,
            "--verdict",
            verdict,
            "--sha",
            sha,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
}

#[test]
fn check_gate_help_usage_and_malformed_pr_gate_json_fail_closed() {
    // Oracle: Issue #15 Docs + Known failure modes — --help documents flags; invalid usage or
    // unreadable --pr-gate-json exits 2; malformed JSON exits 1 (parse refusal).
    let tmp = TempDir::new("usage");
    let (repo, _wt) = init_concert(&tmp, "gu1", None);

    let root_help = run_cli(&repo, &["--help"]);
    assert_eq!(root_help.status.code(), Some(0));
    assert!(stdout_str(&root_help).contains("check-gate"));

    let help = run_cli(&repo, &["check-gate", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help_txt = stdout_str(&help);
    assert!(help_txt.contains("--require-reviewer"));
    assert!(help_txt.contains("--pr <number>"));
    assert!(help_txt.contains("--pr-gate-json <file>"));

    // Usage errors -> exit 2
    let missing_train = run_cli(&repo, &["check-gate", "--concert", "gu1"]);
    assert_eq!(missing_train.status.code(), Some(2));

    let bad_pr = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gu1",
            "--train",
            "a",
            "--pr",
            "0",
        ],
    );
    assert_eq!(bad_pr.status.code(), Some(2));

    let unreadable = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gu1",
            "--train",
            "a",
            "--pr-gate-json",
            "/nonexistent/pr-gate.json",
        ],
    );
    assert_eq!(unreadable.status.code(), Some(2));

    let both = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gu1",
            "--train",
            "a",
            "--pr",
            "42",
            "--pr-gate-json",
            &tmp.path().join("x.json").to_string_lossy(),
        ],
    );
    assert_eq!(both.status.code(), Some(2));
}

#[test]
fn check_gate_malformed_and_incomplete_pr_gate_json_fail_closed_on_passing_train() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXMh — invalid --pr-gate-json snapshots must fail with
    // exit 1 and parse refusal on stderr even on a boarded train whose local gates pass.
    let tmp = TempDir::new("malformed-pr-json");
    let (repo, _wt) = init_concert(&tmp, "gm1", None);
    let (_i1, head_sha) = claim_and_board(&repo, "gm1", "w1", "seed-gate.txt");
    record_review(&repo, "gm1", "a", "baker-street", "READY", &head_sha);

    let local_ok = run_cli(&repo, &["check-gate", "--concert", "gm1", "--train", "a"]);
    assert_eq!(
        local_ok.status.code(),
        Some(0),
        "baseline local gate must pass before invalid-snapshot checks; stderr={}",
        stderr_str(&local_ok)
    );

    // Malformed JSON -> exit 1 (parse refusal, never defaults to green)
    let malformed_path = tmp.path().join("bad.json");
    fs::write(&malformed_path, "{ not valid json").expect("write bad json");
    let malformed = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gm1",
            "--train",
            "a",
            "--pr-gate-json",
            &malformed_path.to_string_lossy(),
        ],
    );
    assert_eq!(malformed.status.code(), Some(1));
    assert!(
        stderr_str(&malformed).contains("invalid --pr-gate-json"),
        "expected parse refusal on stderr, got: {}",
        stderr_str(&malformed)
    );
    assert_eq!(
        stdout_str(&malformed),
        "",
        "parse refusal must not emit a gate report on stdout"
    );

    // Missing required PR gate fields -> exit 1 (never default unresolved_threads or ci to green)
    let incomplete_path = tmp.path().join("incomplete.json");
    fs::write(
        &incomplete_path,
        r#"{"head_sha": "1111111111111111111111111111111111111111"}"#,
    )
    .expect("write incomplete");
    let incomplete = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gm1",
            "--train",
            "a",
            "--pr-gate-json",
            &incomplete_path.to_string_lossy(),
        ],
    );
    assert_eq!(incomplete.status.code(), Some(1));
    assert!(
        stderr_str(&incomplete).contains("invalid --pr-gate-json"),
        "expected parse refusal on stderr, got: {}",
        stderr_str(&incomplete)
    );
    assert_eq!(
        stdout_str(&incomplete),
        "",
        "parse refusal must not emit a gate report on stdout"
    );
}

#[test]
fn check_gate_golden_passes_with_ready_review_and_clean_pr_gate_json() {
    // Oracle: Issue #15 Golden — boarded commit + current READY baker-street review + clean PR gate exits 0.
    let tmp = TempDir::new("golden");
    let (repo, _wt) = init_concert(&tmp, "gg1", None);

    let (_i1, head_sha) = claim_and_board(&repo, "gg1", "w1", "one.txt");
    record_review(&repo, "gg1", "a", "baker-street", "READY", &head_sha);

    let state_before = run_git_ok(&repo, &["rev-parse", "refs/symphony/concerts/gg1/state"]);

    // Local-only check-gate
    let local_ok = run_cli(
        &repo,
        &["check-gate", "--concert", "gg1", "--train", "a", "--json"],
    );
    assert_eq!(
        local_ok.status.code(),
        Some(0),
        "stdout={}, stderr={}",
        stdout_str(&local_ok),
        stderr_str(&local_ok)
    );
    let local_json = parse_stdout_json(&local_ok);
    assert_eq!(
        local_json.get("ok").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        local_json.get("train").and_then(JsonValue::as_str),
        Some("a")
    );
    assert_eq!(
        local_json.get("head_sha").and_then(JsonValue::as_str),
        Some(head_sha.as_str())
    );
    assert_eq!(refusal_codes(&local_json), Vec::<String>::new());

    // With clean --pr-gate-json
    let pr_file = tmp.path().join("pr-clean.json");
    fs::write(
        &pr_file,
        format!(
            r#"{{"head_sha":"{head_sha}","ci":"passing","unresolved_threads":0,"review_decision":"APPROVED","admin_bypass":false}}"#
        ),
    )
    .expect("write pr json");
    let pr_ok = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gg1",
            "--train",
            "a",
            "--pr-gate-json",
            &pr_file.to_string_lossy(),
            "--json",
        ],
    );
    assert_eq!(
        pr_ok.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&pr_ok)
    );
    let pr_json = parse_stdout_json(&pr_ok);
    assert_eq!(pr_json.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(refusal_codes(&pr_json), Vec::<String>::new());

    // Human mode
    let human_ok = run_cli(&repo, &["check-gate", "--concert", "gg1", "--train", "a"]);
    assert_eq!(human_ok.status.code(), Some(0));
    assert!(stdout_str(&human_ok).contains("PASSED"));

    // Read-only invariant: state_ref never mutated!
    assert_eq!(
        run_git_ok(&repo, &["rev-parse", "refs/symphony/concerts/gg1/state"]),
        state_before
    );
}

#[test]
fn check_gate_refuses_missing_non_ready_stale_and_multi_reviewer_gaps() {
    // Oracle: Issue #15 Edges — missing review, non-READY verdicts, stale SHA, multiple --require-reviewer.
    let tmp = TempDir::new("reviews");
    let (repo, wt) = init_concert(&tmp, "gr1", None);
    let (_i1, head1) = claim_and_board(&repo, "gr1", "w1", "one.txt");

    // 1. Missing default baker-street review
    let missing = run_cli(
        &repo,
        &["check-gate", "--concert", "gr1", "--train", "a", "--json"],
    );
    assert_eq!(missing.status.code(), Some(1));
    let mj = parse_stdout_json(&missing);
    assert_eq!(mj.get("ok").and_then(JsonValue::as_bool), Some(false));
    assert_eq!(refusal_codes(&mj), vec!["review_missing"]);

    // 2. Non-READY verdicts all refuse with review_not_ready
    for verdict in ["CHANGES_REQUIRED", "INVESTIGATION_REQUIRED", "BLOCKED"] {
        record_review(&repo, "gr1", "a", "baker-street", verdict, &head1);
        let out = run_cli(
            &repo,
            &["check-gate", "--concert", "gr1", "--train", "a", "--json"],
        );
        assert_eq!(out.status.code(), Some(1), "verdict {verdict} must refuse");
        let j = parse_stdout_json(&out);
        assert_eq!(refusal_codes(&j), vec!["review_not_ready"]);
    }

    // 3. READY on head1, then commit added to train -> review_stale
    record_review(&repo, "gr1", "a", "baker-street", "READY", &head1);
    let train_wt = wt.join("gr1").join("train-a");
    let head2 = commit_file(&train_wt, "extra.txt", "extra\n", "commit after review");
    let stale = run_cli(
        &repo,
        &["check-gate", "--concert", "gr1", "--train", "a", "--json"],
    );
    assert_eq!(stale.status.code(), Some(1));
    let sj = parse_stdout_json(&stale);
    assert_eq!(refusal_codes(&sj), vec!["review_stale"]);
    assert_eq!(
        sj.get("head_sha").and_then(JsonValue::as_str),
        Some(head2.as_str())
    );

    // 4. Multiple --require-reviewer flags: baker-street READY on head2, codex missing -> refused
    record_review(&repo, "gr1", "a", "baker-street", "READY", &head2);
    let multi_miss = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gr1",
            "--train",
            "a",
            "--require-reviewer",
            "baker-street",
            "--require-reviewer",
            "codex",
            "--json",
        ],
    );
    assert_eq!(multi_miss.status.code(), Some(1));
    let mmj = parse_stdout_json(&multi_miss);
    assert_eq!(refusal_codes(&mmj), vec!["review_missing"]);
    assert!(stdout_str(&multi_miss).contains("codex"));

    // Once codex records READY on head2 -> passes!
    record_review(&repo, "gr1", "a", "codex", "READY", &head2);
    let multi_ok = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gr1",
            "--train",
            "a",
            "--require-reviewer",
            "baker-street",
            "--require-reviewer",
            "codex",
            "--json",
        ],
    );
    assert_eq!(multi_ok.status.code(), Some(0));
}

#[test]
fn check_gate_refuses_empty_train_and_active_ejection_holds() {
    // Oracle: Issue #15 Acceptance — empty train and active ejection holds on boarded tasks refuse.
    let tmp = TempDir::new("holds");
    let (repo, _wt) = init_concert(&tmp, "gh1", None);

    // 1. Empty train (no boarded commits)
    let empty_head = run_git_ok(&repo, &["rev-parse", "refs/heads/train/gh1/a"]);
    record_review(&repo, "gh1", "a", "baker-street", "READY", &empty_head);
    let empty_out = run_cli(
        &repo,
        &["check-gate", "--concert", "gh1", "--train", "a", "--json"],
    );
    assert_eq!(empty_out.status.code(), Some(1));
    let ej = parse_stdout_json(&empty_out);
    assert_eq!(refusal_codes(&ej), vec!["train_empty"]);

    // 2. Board #1 and #3 on train a, flip a -> b (Issue #25 wave boundary), board #2 on train b,
    //    then eject #1 from train a -> #2 on train b has an active ejection hold!
    let (i1, sha1) = claim_and_board(&repo, "gh1", "w1", "one.txt");
    let (_i3, _sha3) = claim_and_board(&repo, "gh1", "w2", "three.txt");
    assert_eq!(
        run_cli(&repo, &["flip-train", "--concert", "gh1"])
            .status
            .code(),
        Some(0)
    );
    let (_i2, _sha2) = claim_and_board(&repo, "gh1", "w3", "two.txt");
    let eject = run_cli(
        &repo,
        &[
            "eject",
            "--concert",
            "gh1",
            "--train",
            "a",
            "--issue",
            &i1,
            "--merge-sha",
            &sha1,
            "--reason",
            "regression",
        ],
    );
    assert_eq!(
        eject.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&eject)
    );

    let train_b_head = run_git_ok(&repo, &["rev-parse", "refs/heads/train/gh1/b"]);
    record_review(&repo, "gh1", "b", "baker-street", "READY", &train_b_head);

    let held_out = run_cli(
        &repo,
        &["check-gate", "--concert", "gh1", "--train", "b", "--json"],
    );
    assert_eq!(held_out.status.code(), Some(1));
    let hj = parse_stdout_json(&held_out);
    assert_eq!(refusal_codes(&hj), vec!["ejection_hold"]);
    assert!(stdout_str(&held_out).contains("example/demo#2"));
}

#[test]
fn check_gate_collects_all_simultaneous_local_and_pr_refusals_in_deterministic_order() {
    // Oracle: Issue #15 Edges + Fuzz & stress — all PR refusal modes + deterministic ordering.
    let tmp = TempDir::new("all-refusals");
    let (repo, _wt) = init_concert(&tmp, "ga1", None);

    // Leave train empty, leave baker-street missing, AND pass a PR gate JSON failing EVERY PR check!
    let pr_bad = tmp.path().join("pr-bad.json");
    fs::write(
        &pr_bad,
        r#"{
          "head_sha": "ffffffffffffffffffffffffffffffffffffffff",
          "ci": "failed",
          "unresolved_threads": 3,
          "review_decision": "CHANGES_REQUESTED",
          "admin_bypass": true
        }"#,
    )
    .expect("write bad pr json");

    let run1 = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "ga1",
            "--train",
            "a",
            "--pr-gate-json",
            &pr_bad.to_string_lossy(),
            "--json",
        ],
    );
    let run2 = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "ga1",
            "--train",
            "a",
            "--pr-gate-json",
            &pr_bad.to_string_lossy(),
            "--json",
        ],
    );
    assert_eq!(run1.status.code(), Some(1));
    assert_eq!(
        stdout_str(&run1),
        stdout_str(&run2),
        "refusal output must be deterministic"
    );

    let j = parse_stdout_json(&run1);
    assert_eq!(j.get("ok").and_then(JsonValue::as_bool), Some(false));
    assert_eq!(
        refusal_codes(&j),
        vec![
            "train_empty",
            "review_missing",
            "pr_head_sha_mismatch",
            "pr_ci_failed",
            "pr_unresolved_threads",
            "pr_changes_requested",
            "pr_admin_bypass",
        ]
    );
}

fn install_fake_gh(tmp: &TempDir) -> (String, PathBuf, PathBuf) {
    let fake_bin = tmp.path().join("bin");
    fs::create_dir_all(&fake_bin).expect("mkdir fake bin");
    let payload_file = tmp.path().join("gh-response.json");
    let argv_log = tmp.path().join("gh-argv.log");

    let fake_gh = fake_bin.join("gh");
    let script = format!(
        "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> '{}'\ncat '{}'\n",
        argv_log.to_string_lossy(),
        payload_file.to_string_lossy()
    );
    fs::write(&fake_gh, script).expect("write fake gh");
    let mut perms = fs::metadata(&fake_gh).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_gh, perms).expect("chmod");

    let base_path = std::env::var("PATH").unwrap_or_default();
    let custom_path = format!("{}:{base_path}", fake_bin.to_string_lossy());
    (custom_path, payload_file, argv_log)
}

#[test]
fn check_gate_pr_flag_parses_live_gh_graphql_via_shared_parser_offline() {
    // Oracle: Issue #15 Acceptance + Risks — --pr <number> invokes read-only gh api graphql
    // and normalizes via the exact shared parser (tested offline with a fake gh binary).
    let tmp = TempDir::new("gh-fake");
    let (repo, _wt) = init_concert(&tmp, "gp1", None);
    let (_i1, head_sha) = claim_and_board(&repo, "gp1", "w1", "one.txt");
    record_review(&repo, "gp1", "a", "baker-street", "READY", &head_sha);

    let (custom_path, payload_file, argv_log) = install_fake_gh(&tmp);

    // 1. Clean GraphQL PR payload -> exit 0
    fs::write(
        &payload_file,
        format!(
            r#"{{
              "data": {{
                "repository": {{
                  "pullRequest": {{
                    "headRefOid": "{head_sha}",
                    "reviewDecision": "APPROVED",
                    "commits": {{ "nodes": [{{ "commit": {{ "statusCheckRollup": {{ "state": "SUCCESS" }} }} }}] }},
                    "reviewThreads": {{ "pageInfo": {{ "hasNextPage": false }}, "nodes": [{{ "isResolved": true, "isOutdated": false }}] }},
                    "latestReviews": {{ "pageInfo": {{ "hasNextPage": false }}, "nodes": [{{ "state": "APPROVED" }}] }}
                  }}
                }}
              }}
            }}"#
        ),
    )
    .expect("write clean graphql");

    let ok = run_cli_with_env(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gp1",
            "--train",
            "a",
            "--pr",
            "77",
            "--json",
        ],
        &[("SYMPHONY_NOW", FIXED_NOW), ("PATH", &custom_path)],
    );
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stdout={}, stderr={}",
        stdout_str(&ok),
        stderr_str(&ok)
    );
    let logged = fs::read_to_string(&argv_log).expect("read argv log");
    assert!(
        logged.contains("api graphql"),
        "expected gh api graphql: {logged}"
    );

    // 2. Failing GraphQL payload (PENDING CI + 1 unresolved thread + CHANGES_REQUESTED) -> exit 1
    fs::write(
        &payload_file,
        format!(
            r#"{{
              "data": {{
                "repository": {{
                  "pullRequest": {{
                    "headRefOid": "{head_sha}",
                    "reviewDecision": "REVIEW_REQUIRED",
                    "commits": {{ "nodes": [{{ "commit": {{ "statusCheckRollup": {{ "state": "PENDING" }} }} }}] }},
                    "reviewThreads": {{ "pageInfo": {{ "hasNextPage": false }}, "nodes": [{{ "isResolved": false, "isOutdated": false }}] }},
                    "latestReviews": {{ "pageInfo": {{ "hasNextPage": false }}, "nodes": [{{ "state": "CHANGES_REQUESTED" }}] }}
                  }}
                }}
              }}
            }}"#
        ),
    )
    .expect("write dirty graphql");

    let refused = run_cli_with_env(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gp1",
            "--train",
            "a",
            "--pr",
            "77",
            "--json",
        ],
        &[("SYMPHONY_NOW", FIXED_NOW), ("PATH", &custom_path)],
    );
    assert_eq!(refused.status.code(), Some(1));
    let rj = parse_stdout_json(&refused);
    assert_eq!(
        refusal_codes(&rj),
        vec![
            "pr_ci_pending",
            "pr_unresolved_threads",
            "pr_changes_requested"
        ]
    );
}

#[test]
fn check_gate_supports_in_flight_trains_and_sha256_repos() {
    // Oracle: Issue #15 Scope — works for both active and in-flight trains, including SHA-256 repos.
    let tmp = TempDir::new("sha256-inflight");
    let (repo, _wt) = init_concert(&tmp, "gs1", Some("sha256"));
    let (_i1, head_sha) = claim_and_board(&repo, "gs1", "w1", "one.txt");
    assert_eq!(head_sha.len(), 64);

    let flip = run_cli(&repo, &["flip-train", "--concert", "gs1"]);
    assert_eq!(flip.status.code(), Some(0), "stderr: {}", stderr_str(&flip));

    record_review(&repo, "gs1", "a", "baker-street", "READY", &head_sha);

    let gate = run_cli(
        &repo,
        &[
            "check-gate",
            "--concert",
            "gs1",
            "--train",
            "train/gs1/a",
            "--json",
        ],
    );
    assert_eq!(
        gate.status.code(),
        Some(0),
        "stdout={}, stderr={}",
        stdout_str(&gate),
        stderr_str(&gate)
    );
    let gj = parse_stdout_json(&gate);
    assert_eq!(gj.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        gj.get("head_sha").and_then(JsonValue::as_str),
        Some(head_sha.as_str())
    );
}

#[test]
fn check_gate_honors_persisted_review_policy_and_unions_cli_require_reviewer() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXM6 — check-gate evaluates persisted review_policy
    // (including --require-review and --no-review-gate) and unions CLI --require-reviewer flags.
    let tmp = TempDir::new("policy-union");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    init_git_repo(&repo, None);
    let (dag, plan) = write_dag_and_plan(tmp.path());

    // 1. Persisted multi-reviewer policy (baker-street + codex): baker-street alone refuses.
    let init_multi = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "gpol1",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt.to_string_lossy(),
            "--require-review",
            "baker-street",
            "--require-review",
            "codex",
        ],
    );
    assert_eq!(init_multi.status.code(), Some(0));
    let (_i1, head1) = claim_and_board(&repo, "gpol1", "w1", "p1.txt");
    record_review(&repo, "gpol1", "a", "baker-street", "READY", &head1);
    let missing_codex = run_cli(
        &repo,
        &["check-gate", "--concert", "gpol1", "--train", "a", "--json"],
    );
    assert_eq!(missing_codex.status.code(), Some(1));
    assert_eq!(
        refusal_codes(&parse_stdout_json(&missing_codex)),
        vec!["review_missing"]
    );
    assert!(stdout_str(&missing_codex).contains("codex"));

    // 2. Disabled policy (--no-review-gate): boarded train with zero reviews passes check-gate,
    //    while explicit CLI --require-reviewer codex still enforces codex.
    let repo2 = tmp.path().join("repo2");
    let wt2 = tmp.path().join("wt2");
    init_git_repo(&repo2, None);
    let init_off = run_cli(
        &repo2,
        &[
            "init",
            "--concert",
            "gpol2",
            "--dag-file",
            &dag.to_string_lossy(),
            "--plan-file",
            &plan.to_string_lossy(),
            "--worktrees",
            &wt2.to_string_lossy(),
            "--no-review-gate",
        ],
    );
    assert_eq!(init_off.status.code(), Some(0));
    let (_i2, _head2) = claim_and_board(&repo2, "gpol2", "w1", "p2.txt");
    let off_ok = run_cli(
        &repo2,
        &["check-gate", "--concert", "gpol2", "--train", "a", "--json"],
    );
    assert_eq!(
        off_ok.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&off_ok)
    );
    let off_cli = run_cli(
        &repo2,
        &[
            "check-gate",
            "--concert",
            "gpol2",
            "--train",
            "a",
            "--require-reviewer",
            "codex",
            "--json",
        ],
    );
    assert_eq!(off_cli.status.code(), Some(1));
    assert_eq!(
        refusal_codes(&parse_stdout_json(&off_cli)),
        vec!["review_missing"]
    );
}
