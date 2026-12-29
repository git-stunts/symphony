//! Black-box CLI integration tests for Issue #16:
//! requiring current `READY` review attestations in `git symphony mark-landed`,
//! `init --require-review` / `--no-review-gate` persistence, multiple reviewers,
//! staleness/non-READY refusals, legacy state fail-closed default, and zero-mutation invariants.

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

use symphony_core::json::{JsonValue, parse_json};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "symphony-review-gate-{label}-{}-{seq}",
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

const DEMO_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "1616161616161616161616161616161616161616161616161616161616161616",
  "source": { "repository": "example/gate", "roots": [] },
  "nodes": [
    { "id": "example/gate#1", "title": "Task 1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/gate#2", "title": "Task 2", "state": "open", "status": "open", "wave": 0, "rank": 2 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/gate#1", "example/gate#2"]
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

fn commit_file(wt: &Path, rel: &str, content: &str, msg: &str) -> String {
    fs::write(wt.join(rel), content).expect("write file");
    git_in(wt, &["add", "--", rel]);
    git_in(wt, &["commit", "-qm", msg]);
    git_rev_parse(wt, "HEAD")
}

fn symphony(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_git-symphony"))
        .current_dir(repo)
        .args(args)
        .env("SYMPHONY_NOW", "2026-12-29T18:30:00Z")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "10")
        .env("SYMPHONY_HOLDER", "review-gate-test")
        .output()
        .expect("run git-symphony")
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

fn board_one_and_flip(repo: &Path, concert: &str, file: &str) {
    let cl = symphony_json(
        repo,
        &[
            "claim-next",
            "--concert",
            concert,
            "--holder",
            "w1",
            "--json",
        ],
    );
    let issue = cl
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let br = cl
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();
    let wt = PathBuf::from(
        cl.get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    commit_file(&wt, file, "payload\n", &format!("work on {issue}"));
    let _ = symphony_json(
        repo,
        &[
            "merge-to-train",
            "--concert",
            concert,
            "--issue",
            &issue,
            "--branch",
            &br,
            "--json",
        ],
    );
    let _ = symphony_json(repo, &["flip-train", "--concert", concert, "--json"]);
}

#[test]
fn init_persists_review_policy_defaults_repeatable_reviewers_opt_out_and_help() {
    // Oracle: Issue #16 Scope, Approach, Contracts touched, Docs and changelog.
    let tmp = TempDir::new("init-policy");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, DEMO_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    // Help documentation checks.
    let init_help = symphony(&repo, &["init", "--help"]);
    assert_eq!(init_help.status.code(), Some(0));
    let init_help_text = String::from_utf8_lossy(&init_help.stdout);
    assert!(init_help_text.contains("--require-review"));
    assert!(init_help_text.contains("--no-review-gate"));

    let land_help = symphony(&repo, &["mark-landed", "--help"]);
    assert_eq!(land_help.status.code(), Some(0));
    let land_help_text = String::from_utf8_lossy(&land_help.stdout);
    assert!(land_help_text.contains("READY"));

    // Rejected alternative: --skip-review MUST NOT exist on mark-landed (exit 2).
    let skip_err = symphony(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "def1",
            "--train",
            "a",
            "--skip-review",
        ],
    );
    assert_eq!(skip_err.status.code(), Some(2));

    // Default concert: enabled=true, required_reviewers=["baker-street"].
    let init_def = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "def1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );
    let st_def = read_json_ref(&repo, "refs/symphony/concerts/def1/state");
    let pol_def = st_def
        .get("review_policy")
        .expect("review_policy persisted");
    assert_eq!(
        pol_def.get("enabled").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        pol_def
            .get("required_reviewers")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(JsonValue::as_str).collect::<Vec<_>>()),
        Some(vec!["baker-street"])
    );
    assert_eq!(init_def.get("review_policy"), Some(pol_def));

    let status_def = symphony_json(&repo, &["status", "--concert", "def1", "--json"]);
    assert_eq!(status_def.get("review_policy"), Some(pol_def));

    // Custom repeatable --require-review (with duplicate deduplicated cleanly).
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "multi1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--require-review",
            "baker-street",
            "--require-review",
            "codex",
            "--require-review",
            "baker-street",
            "--json",
        ],
    );
    let st_multi = read_json_ref(&repo, "refs/symphony/concerts/multi1/state");
    let pol_multi = st_multi.get("review_policy").expect("review_policy");
    assert_eq!(
        pol_multi.get("enabled").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        pol_multi
            .get("required_reviewers")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(JsonValue::as_str).collect::<Vec<_>>()),
        Some(vec!["baker-street", "codex"])
    );

    // Explicit --no-review-gate persists enabled=false.
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "off1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--no-review-gate",
            "--json",
        ],
    );
    let st_off = read_json_ref(&repo, "refs/symphony/concerts/off1/state");
    let pol_off = st_off.get("review_policy").expect("review_policy");
    assert_eq!(
        pol_off.get("enabled").and_then(JsonValue::as_bool),
        Some(false)
    );

    // Conflicting --no-review-gate + --require-review fails closed with exit 2.
    let conflict = symphony(
        &repo,
        &[
            "init",
            "--concert",
            "badpol",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--no-review-gate",
            "--require-review",
            "baker-street",
        ],
    );
    assert_eq!(conflict.status.code(), Some(2));

    // Empty / dash-prefixed reviewer rejected with exit 2.
    for bad in ["", "   ", "-flag"] {
        let out = symphony(
            &repo,
            &[
                "init",
                "--concert",
                "badrev",
                "--dag-file",
                &dag_s,
                "--allow-unadmitted-dag",
                "--worktrees",
                &wt_s,
                "--require-review",
                bad,
            ],
        );
        assert_eq!(out.status.code(), Some(2), "must reject reviewer '{bad}'");
    }
}

#[test]
fn mark_landed_refuses_missing_non_ready_and_stale_reviews_without_mutating_state() {
    // Oracle: Issue #16 Acceptance #1, #2 + Test plan Golden, Edges, Fuzz/stress.
    let tmp = TempDir::new("default-gate");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, DEMO_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "rg1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );
    board_one_and_flip(&repo, "rg1", "a.txt");
    git_in(
        &repo,
        &["merge", "--no-ff", "-m", "land train a", "train/rg1/a"],
    );

    let tip1 = git_rev_parse(&repo, "refs/heads/train/rg1/a");
    let state_oid_before = git_rev_parse(&repo, "refs/symphony/concerts/rg1/state");
    let epoch_before = read_json_ref(&repo, "refs/symphony/concerts/rg1/state")
        .get("epoch")
        .and_then(JsonValue::as_u64);

    // 1. Missing review -> exits 1, zero state mutation.
    let missing = symphony(&repo, &["mark-landed", "--concert", "rg1", "--train", "a"]);
    assert_eq!(missing.status.code(), Some(1));
    let missing_err = String::from_utf8_lossy(&missing.stderr);
    assert!(
        missing_err.contains("baker-street"),
        "stderr: {missing_err}"
    );
    assert!(
        missing_err.contains("record-review"),
        "stderr: {missing_err}"
    );
    assert_eq!(
        git_rev_parse(&repo, "refs/symphony/concerts/rg1/state"),
        state_oid_before
    );
    assert_eq!(
        read_json_ref(&repo, "refs/symphony/concerts/rg1/state")
            .get("epoch")
            .and_then(JsonValue::as_u64),
        epoch_before
    );

    // 2. Non-READY verdict (CHANGES_REQUIRED) -> exits 1, zero state mutation.
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "rg1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "CHANGES_REQUIRED",
            "--sha",
            &tip1,
            "--json",
        ],
    );
    let state_oid_cr = git_rev_parse(&repo, "refs/symphony/concerts/rg1/state");
    let non_ready = symphony(&repo, &["mark-landed", "--concert", "rg1", "--train", "a"]);
    assert_eq!(non_ready.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&non_ready.stderr).contains("CHANGES_REQUIRED"),
        "stderr: {}",
        String::from_utf8_lossy(&non_ready.stderr)
    );
    assert_eq!(
        git_rev_parse(&repo, "refs/symphony/concerts/rg1/state"),
        state_oid_cr
    );

    // 3. READY on tip1, then superseded by CHANGES_REQUIRED on tip1 -> latest verdict wins, exits 1!
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "rg1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &tip1,
            "--json",
        ],
    );
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "rg1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "CHANGES_REQUIRED",
            "--sha",
            &tip1,
            "--json",
        ],
    );
    let superseded = symphony(&repo, &["mark-landed", "--concert", "rg1", "--train", "a"]);
    assert_eq!(superseded.status.code(), Some(1));

    // 4. READY on tip1, then a new commit is pushed onto train a (tip2) and merged to main -> STALE, exits 1!
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "rg1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &tip1,
            "--json",
        ],
    );
    let train_a_wt = wt.join("rg1/train-a");
    let tip2 = commit_file(
        &train_a_wt,
        "late.txt",
        "post-review\n",
        "post-review commit",
    );
    git_in(
        &repo,
        &["merge", "--no-ff", "-m", "land late commit", "train/rg1/a"],
    );

    let state_oid_stale = git_rev_parse(&repo, "refs/symphony/concerts/rg1/state");
    let stale = symphony(&repo, &["mark-landed", "--concert", "rg1", "--train", "a"]);
    assert_eq!(stale.status.code(), Some(1));
    let stale_err = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stale_err.contains("stale"),
        "stderr must mention stale: {stale_err}"
    );
    assert_eq!(
        git_rev_parse(&repo, "refs/symphony/concerts/rg1/state"),
        state_oid_stale
    );

    // 5. Record READY on tip2 -> mark-landed succeeds with exit 0!
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "rg1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &tip2,
            "--json",
        ],
    );
    let landed = symphony_json(
        &repo,
        &["mark-landed", "--concert", "rg1", "--train", "a", "--json"],
    );
    assert_eq!(landed.get("train").and_then(JsonValue::as_str), Some("a"));
    let final_st = read_json_ref(&repo, "refs/symphony/concerts/rg1/state");
    assert_eq!(
        final_st
            .get("landed_trains")
            .and_then(JsonValue::as_array)
            .map(<[_]>::len),
        Some(1)
    );
}

#[test]
fn mark_landed_requires_every_configured_reviewer_to_have_current_ready_verdict() {
    // Oracle: Issue #16 Edges — multiple required reviewers (--require-review baker-street --require-review codex).
    let tmp = TempDir::new("multi-reviewer");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, DEMO_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "mr1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--require-review",
            "baker-street",
            "--require-review",
            "codex",
            "--json",
        ],
    );
    board_one_and_flip(&repo, "mr1", "m.txt");
    git_in(
        &repo,
        &["merge", "--no-ff", "-m", "land train a", "train/mr1/a"],
    );
    let tip = git_rev_parse(&repo, "refs/heads/train/mr1/a");

    // Only baker-street READY -> refused mentioning missing codex.
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "mr1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &tip,
            "--json",
        ],
    );
    let partial = symphony(&repo, &["mark-landed", "--concert", "mr1", "--train", "a"]);
    assert_eq!(partial.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&partial.stderr).contains("codex"));

    // codex records INVESTIGATION_REQUIRED -> still refused.
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "mr1",
            "--train",
            "a",
            "--reviewer",
            "codex",
            "--verdict",
            "INVESTIGATION_REQUIRED",
            "--sha",
            &tip,
            "--json",
        ],
    );
    let blocked = symphony(&repo, &["mark-landed", "--concert", "mr1", "--train", "a"]);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("INVESTIGATION_REQUIRED"));

    // codex records READY -> both satisfied -> succeeds!
    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "mr1",
            "--train",
            "a",
            "--reviewer",
            "codex",
            "--verdict",
            "READY",
            "--sha",
            &tip,
            "--json",
        ],
    );
    let ok = symphony_json(
        &repo,
        &["mark-landed", "--concert", "mr1", "--train", "a", "--json"],
    );
    assert_eq!(ok.get("train").and_then(JsonValue::as_str), Some("a"));
}

#[test]
fn no_review_gate_allows_unreviewed_land_while_still_enforcing_ancestry() {
    // Oracle: Issue #16 Acceptance #3 — --no-review-gate disables review gate while keeping #13 ancestry.
    let tmp = TempDir::new("no-gate");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, DEMO_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "ng1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--no-review-gate",
            "--json",
        ],
    );
    board_one_and_flip(&repo, "ng1", "ng.txt");

    // Unmerged train STILL fails ancestry verification even with --no-review-gate!
    let unmerged = symphony(&repo, &["mark-landed", "--concert", "ng1", "--train", "a"]);
    assert_eq!(unmerged.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unmerged.stderr).contains("not reachable"));

    // Once merged to main, mark-landed succeeds without any review attestation!
    git_in(
        &repo,
        &["merge", "--no-ff", "-m", "land train a", "train/ng1/a"],
    );
    let landed = symphony_json(
        &repo,
        &["mark-landed", "--concert", "ng1", "--train", "a", "--json"],
    );
    assert_eq!(landed.get("train").and_then(JsonValue::as_str), Some("a"));
}

#[test]
fn legacy_state_without_review_policy_fails_closed_until_baker_street_ready() {
    // Oracle: Issue #16 Known failure modes — legacy concert state missing review_policy fails closed cleanly.
    let tmp = TempDir::new("legacy-policy");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    setup_repo(&repo);
    fs::write(&dag, DEMO_DAG).expect("write dag");
    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "legpol",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );
    board_one_and_flip(&repo, "legpol", "legacy.txt");
    git_in(
        &repo,
        &[
            "merge",
            "--no-ff",
            "-m",
            "land legacy train",
            "train/legpol/a",
        ],
    );
    let tip = git_rev_parse(&repo, "refs/heads/train/legpol/a");

    // Strip review_policy to simulate pre-#16 concert state JSON.
    let mut state_val = read_json_ref(&repo, "refs/symphony/concerts/legpol/state");
    if let JsonValue::Object(ref mut map) = state_val {
        map.remove("review_policy");
    }
    write_json_ref(
        &repo,
        "refs/symphony/concerts/legpol/state",
        &state_val.to_pretty_string(),
        "simulate legacy state without review_policy",
    );

    let refused = symphony(
        &repo,
        &["mark-landed", "--concert", "legpol", "--train", "a"],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("baker-street"));

    let _ = symphony_json(
        &repo,
        &[
            "record-review",
            "--concert",
            "legpol",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &tip,
            "--json",
        ],
    );
    let landed = symphony_json(
        &repo,
        &[
            "mark-landed",
            "--concert",
            "legpol",
            "--train",
            "a",
            "--json",
        ],
    );
    assert_eq!(landed.get("train").and_then(JsonValue::as_str), Some("a"));
}
