//! Black-box CLI integration tests for Issue #11 pre-departure `flip-train` guards:
//! refusing empty trains and trains with active `ejection_holds` on boarded tasks.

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

const FIXED_NOW: &str = "2026-12-29T12:00:00Z";

const CHAIN_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "1111111111111111111111111111111111111111111111111111111111111111",
  "source": { "repository": "example/chain", "roots": [] },
  "nodes": [
    { "id": "example/chain#1", "title": "Task A", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#2", "title": "Task B", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#3", "title": "Task C", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#9", "title": "Unrelated U", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "reduced": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/chain#1", "example/chain#9"],
  "critical_path": ["example/chain#1", "example/chain#2", "example/chain#3"]
}"#;

const CHAIN_PLAN_JSONL: &str = r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01FLIPGUARD000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01FLIPGUARD000000000000001","rank":1,"wave":0,"id":"example/chain#1","title":"Task A","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01FLIPGUARD000000000000001","rank":2,"wave":0,"id":"example/chain#9","title":"Unrelated U","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01FLIPGUARD000000000000001","wave":1,"id":"example/chain#2","title":"Task B","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000004,"seq":5,"run":"01FLIPGUARD000000000000001","wave":2,"id":"example/chain#3","title":"Task C","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000005,"seq":6,"run":"01FLIPGUARD000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
"#;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-flip-guards-{label}-{pid}-{id}"));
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

struct CliFixture {
    tmp: TempDir,
    repo: PathBuf,
    wt: PathBuf,
    dag: PathBuf,
    plan: PathBuf,
}

impl CliFixture {
    fn new(label: &str) -> Self {
        let tmp = TempDir::new(label);
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("wt");
        let dag = tmp.path().join("dag.json");
        let plan = tmp.path().join("plan.jsonl");
        init_git_repo(&repo);
        fs::write(&dag, CHAIN_DAG_JSON).expect("write dag");
        fs::write(&plan, CHAIN_PLAN_JSONL).expect("write plan");
        Self {
            tmp,
            repo,
            wt,
            dag,
            plan,
        }
    }

    fn refresh_uppercase_dag(&self, cid: &str) {
        let upper_dag = self.tmp.path().join("dag-upper.json");
        let upper_plan = self.tmp.path().join("plan-upper.jsonl");
        fs::write(
            &upper_dag,
            CHAIN_DAG_JSON.replace("example/chain", "EXAMPLE/CHAIN"),
        )
        .expect("write upper dag");
        fs::write(
            &upper_plan,
            CHAIN_PLAN_JSONL.replace("example/chain", "EXAMPLE/CHAIN"),
        )
        .expect("write upper plan");
        let ref_out = run_cli(
            &self.repo,
            &[
                "refresh-dag",
                "--concert",
                cid,
                "--dag-file",
                upper_dag.to_str().expect("utf8"),
                "--plan-file",
                upper_plan.to_str().expect("utf8"),
            ],
        );
        assert_eq!(
            ref_out.status.code(),
            Some(0),
            "refresh-dag stderr: {}",
            stderr_str(&ref_out)
        );
    }

    fn init_concert(&self, cid: &str) {
        let out = run_cli(
            &self.repo,
            &[
                "init",
                "--concert",
                cid,
                "--dag-file",
                self.dag.to_str().expect("utf8 dag"),
                "--plan-file",
                self.plan.to_str().expect("utf8 plan"),
                "--worktrees",
                self.wt.to_str().expect("utf8 wt"),
                "--max-in-flight-trains",
                "2",
                "--json",
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "init stderr: {}",
            stderr_str(&out)
        );
    }

    fn claim_next(&self, cid: &str, holder: &str) -> (String, PathBuf, String) {
        let out = run_cli(
            &self.repo,
            &["claim-next", "--concert", cid, "--holder", holder, "--json"],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "claim-next stderr: {}",
            stderr_str(&out)
        );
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
        (issue, wt, branch)
    }

    fn claim_and_board(
        &self,
        cid: &str,
        holder: &str,
        file: &str,
        content: &str,
    ) -> (String, String) {
        let (issue, wt, branch) = self.claim_next(cid, holder);
        commit_file(&wt, file, content, &format!("implement {issue}"));
        let out = run_cli(
            &self.repo,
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
            out.status.code(),
            Some(0),
            "merge-to-train stderr: {}",
            stderr_str(&out)
        );
        let json = parse_stdout_json(&out);
        let sha = json
            .get("merge_sha")
            .and_then(JsonValue::as_str)
            .expect("merge_sha")
            .to_owned();
        (issue, sha)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RepoSnapshot {
    branches: String,
    worktrees: String,
    state_oid: String,
    epoch: u64,
}

fn snapshot_repo(repo: &Path, cid: &str) -> RepoSnapshot {
    let branches_out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "branch",
            "--list",
            "--format=%(refname:short) %(objectname)",
        ])
        .output()
        .expect("git branch");
    assert!(branches_out.status.success());

    let wt_out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .expect("git worktree list");
    assert!(wt_out.status.success());

    let state_ref = format!("refs/symphony/concerts/{cid}/state");
    let state_oid = rev_parse(repo, &state_ref);

    let status_out = run_cli(repo, &["status", "--concert", cid, "--json"]);
    assert_eq!(status_out.status.code(), Some(0));
    let status_json = parse_stdout_json(&status_out);
    let epoch = status_json
        .get("epoch")
        .and_then(JsonValue::as_u64)
        .expect("status epoch");

    RepoSnapshot {
        branches: String::from_utf8_lossy(&branches_out.stdout).into_owned(),
        worktrees: String::from_utf8_lossy(&wt_out.stdout).into_owned(),
        state_oid,
        epoch,
    }
}

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_git-symphony")
}

fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    Command::new(cli_bin())
        .current_dir(cwd)
        .args(args)
        .env("SYMPHONY_NOW", FIXED_NOW)
        .env("SYMPHONY_HOLDER", "flip-guard-test")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "5")
        .output()
        .expect("execute git-symphony")
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    let text = String::from_utf8_lossy(&out.stdout);
    parse_json(&text).expect("stdout must contain valid JSON")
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
    fs::write(dir.join("README.txt"), "seed\n").expect("write README");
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

fn rev_parse(dir: &Path, rev: &str) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", rev])
        .output()
        .expect("git rev-parse");
    assert!(out.status.success(), "rev-parse {rev} failed");
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

#[test]
fn flip_train_refuses_empty_active_train_without_mutating_repo() {
    // Oracle: Issue #11 Acceptance 1 — empty active train exits 1 leaving branches, worktrees, state unchanged.
    let fx = CliFixture::new("empty");
    fx.init_concert("fgempty");
    let before = snapshot_repo(&fx.repo, "fgempty");

    let out = run_cli(&fx.repo, &["flip-train", "--concert", "fgempty", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_str(&out).contains("empty"),
        "expected empty train error in stderr: {}",
        stderr_str(&out)
    );
    assert_eq!(snapshot_repo(&fx.repo, "fgempty"), before);
    assert!(!fx.wt.join("fgempty/train-b").exists());
}

#[test]
fn flip_train_refuses_train_emptied_after_ejecting_all_boarded_issues() {
    // Oracle: Issue #11 Test plan Edge — active train where all boarded issues were ejected is empty -> refused.
    let fx = CliFixture::new("emptied-by-eject");
    fx.init_concert("fgejempty");
    let (issue1, sha1) = fx.claim_and_board("fgejempty", "w1", "a.txt", "task A\n");
    assert_eq!(issue1, "example/chain#1");

    let ej = run_cli(
        &fx.repo,
        &[
            "eject",
            "--concert",
            "fgejempty",
            "--train",
            "a",
            "--issue",
            "example/chain#1",
            "--merge-sha",
            &sha1,
            "--reason",
            "regression",
        ],
    );
    assert_eq!(
        ej.status.code(),
        Some(0),
        "eject stderr: {}",
        stderr_str(&ej)
    );
    let before = snapshot_repo(&fx.repo, "fgejempty");

    let flip = run_cli(&fx.repo, &["flip-train", "--concert", "fgejempty"]);
    assert_eq!(flip.status.code(), Some(1));
    assert!(
        stderr_str(&flip).contains("empty"),
        "expected empty train error in stderr: {}",
        stderr_str(&flip)
    );
    assert_eq!(snapshot_repo(&fx.repo, "fgejempty"), before);
}

fn assert_flip_ok(repo: &Path, concert: &str) {
    let out = run_cli(repo, &["flip-train", "--concert", concert]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "flip-train stderr: {}",
        stderr_str(&out)
    );
}

#[test]
fn flip_train_refuses_held_boarded_task_including_case_mismatch_then_succeeds_after_reconcile() {
    // Oracle: Issue #11 Acceptance 2 & 3 + Known failure mode (case mismatch on issue key).
    let fx = CliFixture::new("held-reconcile");
    fx.init_concert("fgheld");

    // Board #1 (A) on train a, flip a -> b (Issue #25 wave boundary), then board #9 (U) and #2 (B) on train b.
    let (i1, sha1) = fx.claim_and_board("fgheld", "w1", "a.txt", "A\n");
    assert_eq!(i1, "example/chain#1");
    assert_flip_ok(&fx.repo, "fgheld");
    let (i9, _) = fx.claim_and_board("fgheld", "w2", "u.txt", "U\n");
    assert_eq!(i9, "example/chain#9");
    let (i2, _) = fx.claim_and_board("fgheld", "w1", "b.txt", "B\n");
    assert_eq!(i2, "example/chain#2");

    // Eject #1 from train a -> #2 is boarded on active train b and now carries an active ejection_hold.
    let ej = run_cli(
        &fx.repo,
        &[
            "eject",
            "--concert",
            "fgheld",
            "--train",
            "a",
            "--issue",
            "example/chain#1",
            "--merge-sha",
            &sha1,
            "--reason",
            "A broken",
        ],
    );
    assert_eq!(
        ej.status.code(),
        Some(0),
        "eject stderr: {}",
        stderr_str(&ej)
    );
    let before = snapshot_repo(&fx.repo, "fgheld");

    let blocked = run_cli(&fx.repo, &["flip-train", "--concert", "fgheld", "--json"]);
    assert_eq!(blocked.status.code(), Some(1));
    let blocked_err = stderr_str(&blocked);
    assert!(
        blocked_err.contains("example/chain#2"),
        "expected held issue named in stderr: {blocked_err}"
    );
    assert_eq!(snapshot_repo(&fx.repo, "fgheld"), before);
    assert!(!fx.wt.join("fgheld/train-c").exists());

    // Refresh DAG with UPPERCASE repo casing; train_issues still holds lowercase #2 vs uppercase DAG.
    fx.refresh_uppercase_dag("fgheld");

    // Unpark & reboard #1 (now EXAMPLE/CHAIN#1) -> #2 is still held until reconciled!
    let unpark = run_cli(
        &fx.repo,
        &[
            "unpark",
            "--concert",
            "fgheld",
            "--issue",
            "EXAMPLE/CHAIN#1",
        ],
    );
    assert_eq!(unpark.status.code(), Some(0));
    let (re1, _) = fx.claim_and_board("fgheld", "w1", "a2.txt", "A fixed\n");
    assert_eq!(re1, "EXAMPLE/CHAIN#1");

    let before_reconcile = snapshot_repo(&fx.repo, "fgheld");
    let still_blocked = run_cli(&fx.repo, &["flip-train", "--concert", "fgheld"]);
    assert_eq!(still_blocked.status.code(), Some(1));
    assert!(
        stderr_str(&still_blocked).contains("example/chain#2"),
        "expected held issue named before reconcile: {}",
        stderr_str(&still_blocked)
    );
    assert_eq!(snapshot_repo(&fx.repo, "fgheld"), before_reconcile);

    // Reconcile #2 using uppercase canonical ID, then flip-train must succeed!
    let rec = run_cli(
        &fx.repo,
        &[
            "reconcile",
            "--concert",
            "fgheld",
            "--issue",
            "EXAMPLE/CHAIN#2",
            "--reason",
            "re-verified on restored A",
        ],
    );
    assert_eq!(
        rec.status.code(),
        Some(0),
        "reconcile stderr: {}",
        stderr_str(&rec)
    );

    let ok_flip = run_cli(&fx.repo, &["flip-train", "--concert", "fgheld", "--json"]);
    assert_eq!(
        ok_flip.status.code(),
        Some(0),
        "flip-train stderr: {}",
        stderr_str(&ok_flip)
    );
    let ok_json = parse_stdout_json(&ok_flip);
    assert_eq!(
        ok_json
            .get("active_train")
            .and_then(|v| v.get("slug"))
            .and_then(JsonValue::as_str),
        Some("c")
    );
    assert!(fx.wt.join("fgheld/train-c").is_dir());
}

#[test]
fn flip_train_succeeds_after_ejecting_held_descendant_on_non_empty_train() {
    // Oracle: Issue #11 Acceptance 3 — ejecting the held descendant on a non-empty train allows flip-train.
    let fx = CliFixture::new("eject-held-desc");
    fx.init_concert("fgejdesc");

    let (_, sha1) = fx.claim_and_board("fgejdesc", "w1", "a.txt", "A\n");
    assert_flip_ok(&fx.repo, "fgejdesc");
    let (_, _) = fx.claim_and_board("fgejdesc", "w2", "u.txt", "U\n");
    let (_, sha2) = fx.claim_and_board("fgejdesc", "w1", "b.txt", "B\n");

    let ej1 = run_cli(
        &fx.repo,
        &[
            "eject",
            "--concert",
            "fgejdesc",
            "--train",
            "a",
            "--issue",
            "example/chain#1",
            "--merge-sha",
            &sha1,
            "--reason",
            "A failed",
        ],
    );
    assert_eq!(ej1.status.code(), Some(0));

    // Held #2 blocks departure of active train b.
    let blocked = run_cli(&fx.repo, &["flip-train", "--concert", "fgejdesc"]);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(stderr_str(&blocked).contains("example/chain#2"));

    // Eject #2 from train b -> #9 remains cleanly boarded on train b -> flip-train succeeds.
    let ej2 = run_cli(
        &fx.repo,
        &[
            "eject",
            "--concert",
            "fgejdesc",
            "--train",
            "b",
            "--issue",
            "example/chain#2",
            "--merge-sha",
            &sha2,
            "--reason",
            "drop stale B",
        ],
    );
    assert_eq!(
        ej2.status.code(),
        Some(0),
        "eject #2 stderr: {}",
        stderr_str(&ej2)
    );

    let ok_flip = run_cli(&fx.repo, &["flip-train", "--concert", "fgejdesc", "--json"]);
    assert_eq!(
        ok_flip.status.code(),
        Some(0),
        "flip-train stderr: {}",
        stderr_str(&ok_flip)
    );
}

#[test]
fn flip_train_allows_hold_on_claimed_unboarded_task_when_boarded_tasks_are_clean() {
    // Oracle: Issue #11 Test plan Edge — hold on claimed-but-unboarded task does not block departure.
    let fx = CliFixture::new("claimed-hold-only");
    fx.init_concert("fgclaimed");

    let (_, sha1) = fx.claim_and_board("fgclaimed", "w1", "a.txt", "A\n");
    let (_, _) = fx.claim_and_board("fgclaimed", "w2", "u.txt", "U\n");
    let (claimed2, _, _) = fx.claim_next("fgclaimed", "w3");
    assert_eq!(claimed2, "example/chain#2");

    // Eject #1 -> #2 gets a `claimed` ejection hold (not boarded); #9 is boarded & clean on train a.
    let ej1 = run_cli(
        &fx.repo,
        &[
            "eject",
            "--concert",
            "fgclaimed",
            "--train",
            "a",
            "--issue",
            "example/chain#1",
            "--merge-sha",
            &sha1,
            "--reason",
            "A failed",
        ],
    );
    assert_eq!(ej1.status.code(), Some(0));

    let ok_flip = run_cli(
        &fx.repo,
        &["flip-train", "--concert", "fgclaimed", "--json"],
    );
    assert_eq!(
        ok_flip.status.code(),
        Some(0),
        "flip-train stderr: {}",
        stderr_str(&ok_flip)
    );
}

#[test]
fn flip_train_allows_adopted_train_with_boarded_issues_and_rejects_force_flag() {
    // Oracle: Issue #11 Test plan Edge (adopted train with --boarded) + Approach (no --force flag).
    let fx = CliFixture::new("adopted");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.repo)
            .args(["checkout", "-q", "-b", "train/fgad/a"])
            .status()
            .expect("checkout")
            .success()
    );
    commit_file(&fx.repo, "adopted.txt", "adopted\n", "adopted work");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.repo)
            .args(["checkout", "-q", "main"])
            .status()
            .expect("checkout main")
            .success()
    );

    let init = run_cli(
        &fx.repo,
        &[
            "init",
            "--concert",
            "fgad",
            "--dag-file",
            fx.dag.to_str().expect("utf8"),
            "--plan-file",
            fx.plan.to_str().expect("utf8"),
            "--worktrees",
            fx.wt.to_str().expect("utf8"),
            "--adopt-train",
            "train/fgad/a",
            "--boarded",
            "example/chain#1",
            "--json",
        ],
    );
    assert_eq!(
        init.status.code(),
        Some(0),
        "init stderr: {}",
        stderr_str(&init)
    );

    // --force must be rejected as an unknown option (exit 2).
    let force = run_cli(&fx.repo, &["flip-train", "--concert", "fgad", "--force"]);
    assert_eq!(force.status.code(), Some(2));
    assert!(stderr_str(&force).contains("unknown option: --force"));

    // Adopted train with boarded issue is non-empty and hold-free -> flip-train succeeds.
    let flip = run_cli(&fx.repo, &["flip-train", "--concert", "fgad", "--json"]);
    assert_eq!(
        flip.status.code(),
        Some(0),
        "flip-train stderr: {}",
        stderr_str(&flip)
    );
}
