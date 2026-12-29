//! CLI integration tests for `claim-next --issue <owner/repo#N|N>`, including
//! every inadmissible refusal rule, usage validation, and remote CAS contention.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "integration tests assert loudly on CLI contracts"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const SELECTOR_DAG: &str = r#"{
  "source": { "repository": "example/sel", "roots": [] },
  "nodes": [
    { "id": "example/sel#1", "title": "Top rank", "state": "open", "status": "open", "rank": 1, "holds": [] },
    { "id": "example/sel#3", "title": "Second rank", "state": "open", "status": "open", "rank": 2, "holds": [] },
    { "id": "example/sel#5", "title": "GPU one", "state": "open", "status": "open", "rank": 3, "holds": ["device/gpu"] },
    { "id": "example/sel#6", "title": "GPU two", "state": "open", "status": "open", "rank": 4, "holds": ["device/gpu"] },
    { "id": "example/sel#7", "title": "Withheld", "state": "open", "status": "blocked", "rank": 5, "holds": [] },
    { "id": "example/sel#8", "title": "Runner one", "state": "open", "status": "open", "rank": 6, "meters": ["runner"] },
    { "id": "example/sel#9", "title": "Runner two", "state": "open", "status": "open", "rank": 7, "meters": ["runner"] },
    { "id": "example/sel#2", "title": "Waits for top", "state": "blocked", "status": "open", "holds": [] },
    { "id": "example/sel#10", "title": "Opaque", "state": "open", "status": "open", "opaque": true, "holds": [] },
    { "id": "example/sel#11", "title": "Untrusted", "state": "open", "status": "open", "untrusted": true, "holds": [] },
    { "id": "example/other#3", "title": "Foreign", "state": "open", "status": "open", "holds": [] },
    { "id": "example/sel#4", "title": "Finished", "state": "done" }
  ],
  "edges": { "declared": [{ "from": "example/sel#1", "to": "example/sel#2" }] }
}"#;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-selector-test-{label}-{pid}-{id}"));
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

fn parse_ok_json(out: &Output) -> JsonValue {
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0, got {:?}; stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    parse_json(&String::from_utf8_lossy(&out.stdout)).expect("valid JSON")
}

fn setup_selector_concert(tmp: &TempDir, concert_id: &str) -> (PathBuf, PathBuf) {
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, SELECTOR_DAG).expect("write dag");

    let out = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            concert_id,
            "--dag-file",
            dag.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (repo, wt)
}

fn assert_claim_refused(repo: &Path, concert_id: &str, selector: &str, rule: &str, detail: &str) {
    let refs_before = run_git(repo, &["for-each-ref", "refs/symphony", "refs/heads"]);
    let out = run_cli(
        repo,
        &[
            "claim-next",
            "--concert",
            concert_id,
            "--issue",
            selector,
            "--holder",
            "w9",
            "--json",
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "claim-next --issue {selector} should exit 1; stdout={stdout}, stderr={stderr}"
    );
    assert!(
        stderr.contains(rule),
        "stderr for {selector} must contain rule '{rule}': {stderr}"
    );
    assert!(
        stderr.contains(detail),
        "stderr for {selector} must contain detail '{detail}': {stderr}"
    );
    let parsed = parse_json(&stdout).expect("refusal stdout under --json must be valid JSON");
    assert_eq!(
        parsed.get("event").and_then(JsonValue::as_str),
        Some("claim-refused")
    );
    assert_eq!(
        parsed.get("concert_id").and_then(JsonValue::as_str),
        Some(concert_id)
    );
    assert_eq!(parsed.get("rule").and_then(JsonValue::as_str), Some(rule));
    let violations = parsed
        .get("violations")
        .and_then(JsonValue::as_array)
        .expect("violations array");
    assert_ne!(violations.len(), 0);
    assert_eq!(
        violations[0].get("rule").and_then(JsonValue::as_str),
        Some(rule)
    );
    assert!(
        violations[0]
            .get("detail")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .contains(detail)
    );

    let refs_after = run_git(repo, &["for-each-ref", "refs/symphony", "refs/heads"]);
    assert_eq!(
        refs_before, refs_after,
        "refused claim of {selector} must not mutate any ref"
    );
}

#[test]
fn claims_named_non_rank_one_task_and_preserves_default_without_issue() {
    // Oracle: commit 002e959 test_claims_named_task_that_is_not_rank_one
    let tmp = TempDir::new("named");
    let (repo, wt) = setup_selector_concert(&tmp, "sel1");

    let named = parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--issue",
            "Example/SEL#3",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    assert_eq!(
        named.get("issue").and_then(JsonValue::as_str),
        Some("example/sel#3")
    );
    assert_eq!(named.get("holder").and_then(JsonValue::as_str), Some("w1"));
    assert!(wt.join("sel1/example--sel--issue-3").is_dir());

    let numeric = parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--issue",
            "5",
            "--holder",
            "w2",
            "--json",
        ],
    ));
    assert_eq!(
        numeric.get("issue").and_then(JsonValue::as_str),
        Some("example/sel#5")
    );

    let top = parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--holder",
            "w3",
            "--json",
        ],
    ));
    assert_eq!(
        top.get("issue").and_then(JsonValue::as_str),
        Some("example/sel#1")
    );
}

#[test]
fn refuses_every_inadmissible_state_with_exact_rules_and_zero_mutations() {
    // Oracle: commit 002e959 test_refuses_blocked_claimed_and_unknown_tasks +
    // test_refuses_every_other_inadmissible_state
    let tmp = TempDir::new("refuse-all");
    let (repo, _wt) = setup_selector_concert(&tmp, "sel1");

    assert_claim_refused(
        &repo,
        "sel1",
        "example/sel#2",
        "prerequisites",
        "example/sel#1",
    );
    assert_claim_refused(
        &repo,
        "sel1",
        "example/sel#99",
        "unknown-issue",
        "example/sel#99",
    );
    assert_claim_refused(
        &repo,
        "sel1",
        "example/other#3",
        "execution-scope",
        "example/sel",
    );
    assert_claim_refused(&repo, "sel1", "example/sel#4", "done", "example/sel#4");
    assert_claim_refused(&repo, "sel1", "example/sel#10", "opaque", "opaque");
    assert_claim_refused(&repo, "sel1", "example/sel#11", "untrusted", "untrusted");
    assert_claim_refused(
        &repo,
        "sel1",
        "example/sel#7",
        "dispatch-hold",
        "status_blocked",
    );

    parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--issue",
            "5",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    assert_claim_refused(
        &repo,
        "sel1",
        "example/sel#6",
        "holds-conflict",
        "device/gpu",
    );

    parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--issue",
            "8",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    assert_claim_refused(&repo, "sel1", "example/sel#9", "meter-capacity", "runner");

    parse_ok_json(&run_cli(
        &repo,
        &[
            "park",
            "--concert",
            "sel1",
            "--issue",
            "example/sel#3",
            "--kind",
            "blocked",
            "--reason",
            "wait",
            "--json",
        ],
    ));
    assert_claim_refused(&repo, "sel1", "example/sel#3", "parked", "D-001");

    let c1 = parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--issue",
            "1",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    assert_claim_refused(&repo, "sel1", "example/sel#1", "already-claimed", "w1");

    let wt1 = PathBuf::from(c1.get("worktree").and_then(JsonValue::as_str).unwrap());
    commit_file_in_wt(&wt1, "one.txt", "one", "implement #1");
    let m1 = parse_ok_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "sel1",
            "--issue",
            "1",
            "--json",
        ],
    ));
    let sha1 = m1
        .get("merge_sha")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    assert_claim_refused(
        &repo,
        "sel1",
        "example/sel#1",
        "already-boarded",
        "example/sel#1",
    );

    // Flip train a -> train b (anti-chain wave boundary), board #2 on train b, then eject #1 from train a.
    parse_ok_json(&run_cli(
        &repo,
        &["flip-train", "--concert", "sel1", "--json"],
    ));
    let c2 = parse_ok_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "sel1",
            "--issue",
            "2",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    let wt2 = PathBuf::from(c2.get("worktree").and_then(JsonValue::as_str).unwrap());
    commit_file_in_wt(&wt2, "two.txt", "two", "implement #2");
    let m2 = parse_ok_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "sel1",
            "--issue",
            "2",
            "--json",
        ],
    ));
    assert_eq!(
        m2.get("issue").and_then(JsonValue::as_str),
        Some("example/sel#2")
    );

    parse_ok_json(&run_cli(
        &repo,
        &[
            "eject",
            "--concert",
            "sel1",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "broken",
            "--json",
        ],
    ));
    assert_claim_refused(
        &repo,
        "sel1",
        "example/sel#2",
        "ejection-hold",
        "example/sel#2",
    );
}

#[test]
fn ambiguous_empty_missing_and_malformed_selectors_exit_two_without_claiming() {
    // Oracle: commit 002e959 test_ambiguous_and_malformed_selectors_are_usage_errors
    let tmp = TempDir::new("usage");
    let (repo, _wt) = setup_selector_concert(&tmp, "sel1");

    for (args, expected) in [
        (
            vec![
                "claim-next",
                "--concert",
                "sel1",
                "--issue",
                "3",
                "--holder",
                "w1",
            ],
            "ambiguous numeric issue selector",
        ),
        (
            vec![
                "claim-next",
                "--concert",
                "sel1",
                "--issue",
                "",
                "--holder",
                "w1",
            ],
            "invalid issue identifier",
        ),
        (
            vec![
                "claim-next",
                "--concert",
                "sel1",
                "--issue",
                "not-an-issue",
                "--holder",
                "w1",
            ],
            "invalid issue identifier",
        ),
        (
            vec![
                "claim-next",
                "--concert",
                "sel1",
                "--holder",
                "w1",
                "--issue",
            ],
            "option --issue requires a value",
        ),
    ] {
        let out = run_cli(&repo, &args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args {args:?} must exit 2; stderr={stderr}"
        );
        assert!(
            stderr.contains(expected),
            "args {args:?} stderr must contain '{expected}': {stderr}"
        );
    }

    let claims = run_git(&repo, &["for-each-ref", "refs/symphony/claims/"]);
    assert_eq!(claims, "", "usage errors must create zero claim refs");
}

#[test]
fn remote_named_claim_contention_emits_claim_contention_and_cleans_local_ref() {
    // Oracle: commit 002e959 — when concurrent remote CAS contention exhausts all retry
    // attempts for a named --issue, claim-next exits 1 with rule "claim-contention" and
    // leaves zero local claim refs behind.
    let tmp = TempDir::new("remote-contention");
    let bare = tmp.path().join("origin.git");
    let clone = tmp.path().join("clone");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");

    fs::create_dir_all(&bare).expect("mkdir bare");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);

    setup_repo(&clone);
    run_git(&clone, &["remote", "add", "origin", bare.to_str().unwrap()]);
    run_git(&clone, &["push", "-q", "-u", "origin", "main"]);

    fs::write(&dag, SELECTOR_DAG).expect("write dag");
    let init = run_cli(
        &clone,
        &[
            "init",
            "--concert",
            "rc1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--remote",
            "origin",
        ],
    );
    assert_eq!(init.status.code(), Some(0));

    // Install a pre-receive hook on the bare remote that simulates continuous CAS
    // rejection ("stale info") on every remote admission push.
    let hook = bare.join("hooks/pre-receive");
    fs::write(
        &hook,
        "#!/bin/sh\necho 'rejected (stale info): concurrent admission update' >&2\nexit 1\n",
    )
    .expect("write hook");
    let mut perms = fs::metadata(&hook).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&hook, perms).expect("chmod +x hook");

    let out = run_cli(
        &clone,
        &[
            "claim-next",
            "--concert",
            "rc1",
            "--issue",
            "example/sel#3",
            "--holder",
            "w1",
            "--remote",
            "origin",
            "--json",
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "remote contention must exit 1; stdout={stdout}, stderr={stderr}"
    );
    assert!(stderr.contains("claim-contention"));

    let parsed = parse_json(&stdout).expect("valid refusal JSON");
    assert_eq!(
        parsed.get("event").and_then(JsonValue::as_str),
        Some("claim-refused")
    );
    assert_eq!(
        parsed.get("issue").and_then(JsonValue::as_str),
        Some("example/sel#3")
    );
    assert_eq!(
        parsed.get("rule").and_then(JsonValue::as_str),
        Some("claim-contention")
    );
    let violations = parsed
        .get("violations")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(violations.len(), 1);
    assert_eq!(
        violations[0].get("rule").and_then(JsonValue::as_str),
        Some("claim-contention")
    );

    let local_claims = run_git(&clone, &["for-each-ref", "refs/symphony/claims/"]);
    assert_eq!(
        local_claims, "",
        "failed remote contention must clean up its local claim ref"
    );
}

#[test]
fn remote_named_claim_across_two_clones_refuses_second_clone_as_already_claimed() {
    // Two clones sharing a bare remote: clone 1 claims example/sel#3 via --issue;
    // clone 2 attempts the same named issue and receives already-claimed with zero local claim ref.
    let tmp = TempDir::new("remote-two-clones");
    let bare = tmp.path().join("origin.git");
    let clone1 = tmp.path().join("clone1");
    let clone2 = tmp.path().join("clone2");
    let wt1 = tmp.path().join("wt1");
    let wt2 = tmp.path().join("wt2");
    let dag = tmp.path().join("dag.json");

    fs::create_dir_all(&bare).expect("mkdir bare");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);

    setup_repo(&clone1);
    run_git(
        &clone1,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    run_git(&clone1, &["push", "-q", "-u", "origin", "main"]);

    let clone_status = Command::new("git")
        .args([
            "clone",
            "-q",
            bare.to_str().unwrap(),
            clone2.to_str().unwrap(),
        ])
        .status()
        .expect("git clone");
    assert!(clone_status.success());
    run_git(&clone2, &["config", "user.name", "Symphony Test"]);
    run_git(
        &clone2,
        &["config", "user.email", "symphony-test@example.invalid"],
    );

    fs::write(&dag, SELECTOR_DAG).expect("write dag");
    for (repo, wt, cid) in [(&clone1, &wt1, "rc-a"), (&clone2, &wt2, "rc-b")] {
        let out = run_cli(
            repo,
            &[
                "init",
                "--concert",
                cid,
                "--dag-file",
                dag.to_str().unwrap(),
                "--worktrees",
                wt.to_str().unwrap(),
                "--remote",
                "origin",
            ],
        );
        assert_eq!(out.status.code(), Some(0));
    }

    let first = parse_ok_json(&run_cli(
        &clone1,
        &[
            "claim-next",
            "--concert",
            "rc-a",
            "--issue",
            "example/sel#3",
            "--holder",
            "w1",
            "--remote",
            "origin",
            "--json",
        ],
    ));
    assert_eq!(
        first.get("issue").and_then(JsonValue::as_str),
        Some("example/sel#3")
    );

    let second = run_cli(
        &clone2,
        &[
            "claim-next",
            "--concert",
            "rc-b",
            "--issue",
            "example/sel#3",
            "--holder",
            "w2",
            "--remote",
            "origin",
            "--json",
        ],
    );
    assert_eq!(second.status.code(), Some(1));
    let parsed =
        parse_json(&String::from_utf8_lossy(&second.stdout)).expect("valid claim-refused JSON");
    assert_eq!(
        parsed.get("event").and_then(JsonValue::as_str),
        Some("claim-refused")
    );
    assert_eq!(
        parsed.get("rule").and_then(JsonValue::as_str),
        Some("already-claimed")
    );
    assert_eq!(
        run_git(&clone2, &["for-each-ref", "refs/symphony/claims/"]),
        "",
        "second clone must not create a local claim ref"
    );
}

#[test]
fn remote_named_claim_usage_error_and_refusal_leave_mirror_refs_unchanged() {
    // Oracle: PR #31 CodeRabbit finding PRRT_kwDOWkppNc7KM_g0 — when --issue is combined
    // with --remote, neither an ambiguous numeric selector (exit 2) nor an inadmissible
    // refusal (exit 1) may leave updated local mirror refs behind.
    let tmp = TempDir::new("remote-no-mirror-mutation");
    let bare = tmp.path().join("origin.git");
    let clone1 = tmp.path().join("clone1");
    let clone2 = tmp.path().join("clone2");
    let wt1 = tmp.path().join("wt1");
    let wt2 = tmp.path().join("wt2");
    let dag = tmp.path().join("dag.json");

    fs::create_dir_all(&bare).expect("mkdir bare");
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);

    setup_repo(&clone1);
    run_git(
        &clone1,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    run_git(&clone1, &["push", "-q", "-u", "origin", "main"]);

    let clone_status = Command::new("git")
        .args([
            "clone",
            "-q",
            bare.to_str().unwrap(),
            clone2.to_str().unwrap(),
        ])
        .status()
        .expect("git clone");
    assert!(clone_status.success());
    run_git(&clone2, &["config", "user.name", "Symphony Test"]);
    run_git(
        &clone2,
        &["config", "user.email", "symphony-test@example.invalid"],
    );

    fs::write(&dag, SELECTOR_DAG).expect("write dag");
    for (repo, wt, cid) in [(&clone1, &wt1, "rm1"), (&clone2, &wt2, "rm2")] {
        let out = run_cli(
            repo,
            &[
                "init",
                "--concert",
                cid,
                "--dag-file",
                dag.to_str().unwrap(),
                "--worktrees",
                wt.to_str().unwrap(),
                "--remote",
                "origin",
            ],
        );
        assert_eq!(out.status.code(), Some(0));
    }

    // Clone 1 claims example/sel#3 remotely so origin now has claim + admission refs
    // that clone 2 does NOT yet mirror locally.
    parse_ok_json(&run_cli(
        &clone1,
        &[
            "claim-next",
            "--concert",
            "rm1",
            "--issue",
            "example/sel#3",
            "--holder",
            "w1",
            "--remote",
            "origin",
            "--json",
        ],
    ));

    let refs_before = run_git(&clone2, &["for-each-ref", "refs/symphony", "refs/heads"]);

    // 1. Ambiguous numeric selector exits 2 with zero mirror ref changes.
    let ambig = run_cli(
        &clone2,
        &[
            "claim-next",
            "--concert",
            "rm2",
            "--issue",
            "3",
            "--holder",
            "w2",
            "--remote",
            "origin",
        ],
    );
    assert_eq!(ambig.status.code(), Some(2));
    assert_eq!(
        run_git(&clone2, &["for-each-ref", "refs/symphony", "refs/heads"]),
        refs_before,
        "ambiguous --issue with --remote must not mutate mirror refs"
    );

    // 2. Refusal due to remote claim exits 1 with already-claimed and restores/preserves mirrors.
    let refused = run_cli(
        &clone2,
        &[
            "claim-next",
            "--concert",
            "rm2",
            "--issue",
            "example/sel#3",
            "--holder",
            "w2",
            "--remote",
            "origin",
            "--json",
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    let parsed = parse_json(&String::from_utf8_lossy(&refused.stdout)).expect("valid JSON");
    assert_eq!(
        parsed.get("rule").and_then(JsonValue::as_str),
        Some("already-claimed")
    );
    assert_eq!(
        run_git(&clone2, &["for-each-ref", "refs/symphony", "refs/heads"]),
        refs_before,
        "refused --issue with --remote must leave all refs (including mirrors) unchanged"
    );
}
