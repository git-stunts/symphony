//! Black-box CLI integration tests for Issue #26 `--max-in-flight-trains` backpressure in
//! `init` and `flip-train`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW: &str = "2026-12-29T12:00:00Z";

const FOUR_TASKS_DAG_JSON: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "3333333333333333333333333333333333333333333333333333333333333333",
  "source": { "repository": "example/bp", "roots": [] },
  "nodes": [
    { "id": "example/bp#1", "title": "Task 1", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/bp#2", "title": "Task 2", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/bp#3", "title": "Task 3", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 3, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/bp#4", "title": "Task 4", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 4, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [],
    "reduced": [],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/bp#1", "example/bp#2", "example/bp#3", "example/bp#4"],
  "critical_path": ["example/bp#1"]
}"#;

const FOUR_TASKS_PLAN_JSONL: &str = r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01BPPLAN000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"3333333333333333333333333333333333333333333333333333333333333333"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01BPPLAN000000000000000001","rank":1,"wave":0,"id":"example/bp#1","title":"Task 1","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01BPPLAN000000000000000001","rank":2,"wave":0,"id":"example/bp#2","title":"Task 2","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000003,"seq":4,"run":"01BPPLAN000000000000000001","rank":3,"wave":0,"id":"example/bp#3","title":"Task 3","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000004,"seq":5,"run":"01BPPLAN000000000000000001","rank":4,"wave":0,"id":"example/bp#4","title":"Task 4","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000005,"seq":6,"run":"01BPPLAN000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
"#;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-bp-{label}-{pid}-{id}"));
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

struct BpFixture {
    _tmp: TempDir,
    repo: PathBuf,
    wt: PathBuf,
    dag: PathBuf,
    plan: PathBuf,
}

impl BpFixture {
    fn new(label: &str) -> Self {
        let tmp = TempDir::new(label);
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("wt");
        let dag = tmp.path().join("dag.json");
        let plan = tmp.path().join("plan.jsonl");
        init_git_repo(&repo);
        fs::write(&dag, FOUR_TASKS_DAG_JSON).expect("write dag");
        fs::write(&plan, FOUR_TASKS_PLAN_JSONL).expect("write plan");
        Self {
            _tmp: tmp,
            repo,
            wt,
            dag,
            plan,
        }
    }

    fn init_concert(&self, cid: &str, max_in_flight: Option<&str>) -> Output {
        let mut args = vec![
            "init",
            "--concert",
            cid,
            "--dag-file",
            self.dag.to_str().expect("utf8 dag"),
            "--plan-file",
            self.plan.to_str().expect("utf8 plan"),
            "--worktrees",
            self.wt.to_str().expect("utf8 wt"),
            "--no-review-gate",
            "--json",
        ];
        if let Some(cap) = max_in_flight {
            args.push("--max-in-flight-trains");
            args.push(cap);
        }
        run_cli(&self.repo, &args)
    }

    fn claim_and_board(&self, cid: &str, holder: &str, file: &str, content: &str) -> String {
        let claim = run_cli(
            &self.repo,
            &["claim-next", "--concert", cid, "--holder", holder, "--json"],
        );
        assert_eq!(
            claim.status.code(),
            Some(0),
            "claim-next stderr: {}",
            stderr_str(&claim)
        );
        let json = parse_stdout_json(&claim);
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
        commit_file(&wt, file, content, &format!("implement {issue}"));
        let merge = run_cli(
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
            merge.status.code(),
            Some(0),
            "merge-to-train stderr: {}",
            stderr_str(&merge)
        );
        issue
    }

    fn land_train_on_main(&self, cid: &str, slug: &str) {
        let branch = format!("train/{cid}/{slug}");
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&self.repo)
                .args(["merge", "--no-ff", "-m", &format!("land {branch}"), &branch])
                .status()
                .expect("git merge")
                .success()
        );
        let landed = run_cli(
            &self.repo,
            &["mark-landed", "--concert", cid, "--train", slug, "--json"],
        );
        assert_eq!(
            landed.status.code(),
            Some(0),
            "mark-landed stderr: {}",
            stderr_str(&landed)
        );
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
        .expect("epoch");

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
        .env("SYMPHONY_HOLDER", "bp-test")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "10")
        .output()
        .expect("execute git-symphony")
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    parse_json(&stdout_str(out)).expect("stdout must be valid JSON")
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

fn read_state_ref_json(repo: &Path, cid: &str) -> JsonValue {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "show",
            &format!("refs/symphony/concerts/{cid}/state:payload.json"),
        ])
        .output()
        .expect("git show state");
    assert!(out.status.success(), "git show state failed");
    parse_json(&String::from_utf8_lossy(&out.stdout)).expect("valid state json")
}

#[test]
fn init_persists_default_and_custom_max_in_flight_trains_and_rejects_invalid_values() {
    // Oracle: Issue #26 Acceptance 1 & Docs — default 1, custom N, exit 2 on 0/negative/non-int, --help updated.
    let fx = BpFixture::new("init-cap");

    let init_help = run_cli(&fx.repo, &["init", "--help"]);
    assert_eq!(init_help.status.code(), Some(0));
    assert!(
        stdout_str(&init_help).contains("--max-in-flight-trains"),
        "init --help missing --max-in-flight-trains: {}",
        stdout_str(&init_help)
    );
    let flip_help = run_cli(&fx.repo, &["flip-train", "--help"]);
    assert_eq!(flip_help.status.code(), Some(0));
    assert!(
        stdout_str(&flip_help).contains("max_in_flight_trains"),
        "flip-train --help missing max_in_flight_trains: {}",
        stdout_str(&flip_help)
    );

    // Invalid values exit 2 without creating state refs.
    for bad in ["0", "-1", "abc", "01", "1.5"] {
        let out = fx.init_concert("bpbad", Some(bad));
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for --max-in-flight-trains {bad}, stderr: {}",
            stderr_str(&out)
        );
    }
    let state_exists = Command::new("git")
        .arg("-C")
        .arg(&fx.repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "refs/symphony/concerts/bpbad/state",
        ])
        .status()
        .expect("show-ref");
    assert!(
        !state_exists.success(),
        "invalid init must not create state ref"
    );

    // Default omitted -> persisted as train_limits.max_in_flight_trains == 1.
    let def_out = fx.init_concert("bpdef", None);
    assert_eq!(
        def_out.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&def_out)
    );
    let def_state = read_state_ref_json(&fx.repo, "bpdef");
    assert_eq!(
        def_state
            .get("train_limits")
            .and_then(|v| v.get("max_in_flight_trains"))
            .and_then(JsonValue::as_u64),
        Some(1)
    );

    // Custom --max-in-flight-trains 3 -> persisted as 3.
    let custom_out = fx.init_concert("bpcustom", Some("3"));
    assert_eq!(
        custom_out.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&custom_out)
    );
    let custom_state = read_state_ref_json(&fx.repo, "bpcustom");
    assert_eq!(
        custom_state
            .get("train_limits")
            .and_then(|v| v.get("max_in_flight_trains"))
            .and_then(JsonValue::as_u64),
        Some(3)
    );
    let status_out = run_cli(&fx.repo, &["status", "--concert", "bpcustom", "--json"]);
    assert_eq!(status_out.status.code(), Some(0));
    assert_eq!(
        parse_stdout_json(&status_out)
            .get("train_limits")
            .and_then(|v| v.get("max_in_flight_trains"))
            .and_then(JsonValue::as_u64),
        Some(3)
    );
}

#[test]
fn flip_train_default_backpressure_refuses_second_in_flight_and_unblocks_after_mark_landed() {
    // Oracle: Issue #26 Golden — default 1 allows a -> b, refuses b -> c naming a, succeeds after mark-landed a.
    let fx = BpFixture::new("default-bp");
    let init = fx.init_concert("bp1", None);
    assert_eq!(init.status.code(), Some(0));

    fx.claim_and_board("bp1", "w1", "f1.txt", "task 1\n");
    let flip_ab = run_cli(&fx.repo, &["flip-train", "--concert", "bp1", "--json"]);
    assert_eq!(
        flip_ab.status.code(),
        Some(0),
        "flip a->b stderr: {}",
        stderr_str(&flip_ab)
    );

    fx.claim_and_board("bp1", "w2", "f2.txt", "task 2\n");
    let before = snapshot_repo(&fx.repo, "bp1");

    let blocked = run_cli(&fx.repo, &["flip-train", "--concert", "bp1", "--json"]);
    assert_eq!(blocked.status.code(), Some(1));
    let err = stderr_str(&blocked);
    assert!(
        err.contains("max_in_flight_trains") && err.contains('a'),
        "expected cap and unlanded train 'a' in stderr: {err}"
    );
    assert_eq!(snapshot_repo(&fx.repo, "bp1"), before);
    assert!(!fx.wt.join("bp1/train-c").exists());

    // Land train a on main -> flip-train b -> c succeeds.
    fx.land_train_on_main("bp1", "a");
    let flip_bc = run_cli(&fx.repo, &["flip-train", "--concert", "bp1", "--json"]);
    assert_eq!(
        flip_bc.status.code(),
        Some(0),
        "flip b->c stderr: {}",
        stderr_str(&flip_bc)
    );
    assert_eq!(
        parse_stdout_json(&flip_bc)
            .get("active_train")
            .and_then(|v| v.get("slug"))
            .and_then(JsonValue::as_str),
        Some("c")
    );
}

#[test]
fn flip_train_custom_cap_two_allows_two_in_flight_refuses_third_and_unblocks_after_landing_one() {
    // Oracle: Issue #26 Edges — --max-in-flight-trains 2 allows a->b & b->c, refuses c->d naming a and b.
    let fx = BpFixture::new("cap-two");
    let init = fx.init_concert("bp2", Some("2"));
    assert_eq!(init.status.code(), Some(0));

    fx.claim_and_board("bp2", "w1", "f1.txt", "1\n");
    assert_eq!(
        run_cli(&fx.repo, &["flip-train", "--concert", "bp2"])
            .status
            .code(),
        Some(0)
    );
    fx.claim_and_board("bp2", "w2", "f2.txt", "2\n");
    assert_eq!(
        run_cli(&fx.repo, &["flip-train", "--concert", "bp2"])
            .status
            .code(),
        Some(0)
    );
    fx.claim_and_board("bp2", "w3", "f3.txt", "3\n");

    let before = snapshot_repo(&fx.repo, "bp2");
    let blocked = run_cli(&fx.repo, &["flip-train", "--concert", "bp2"]);
    assert_eq!(blocked.status.code(), Some(1));
    let err = stderr_str(&blocked);
    assert!(
        err.contains("a, b"),
        "expected unlanded trains 'a, b' in stderr: {err}"
    );
    assert_eq!(snapshot_repo(&fx.repo, "bp2"), before);

    fx.land_train_on_main("bp2", "a");
    let ok_flip = run_cli(&fx.repo, &["flip-train", "--concert", "bp2", "--json"]);
    assert_eq!(
        ok_flip.status.code(),
        Some(0),
        "flip c->d stderr: {}",
        stderr_str(&ok_flip)
    );
    assert_eq!(
        parse_stdout_json(&ok_flip)
            .get("active_train")
            .and_then(|v| v.get("slug"))
            .and_then(JsonValue::as_str),
        Some("d")
    );
}

#[test]
fn flip_train_legacy_state_without_train_limits_defaults_to_cap_one() {
    // Oracle: Issue #26 Edge — legacy state without train_limits defaults to max_in_flight_trains = 1.
    let fx = BpFixture::new("legacy-cap");
    let init = fx.init_concert("bpleg", None);
    assert_eq!(init.status.code(), Some(0));
    fx.claim_and_board("bpleg", "w1", "f1.txt", "1\n");
    assert_eq!(
        run_cli(&fx.repo, &["flip-train", "--concert", "bpleg"])
            .status
            .code(),
        Some(0)
    );
    fx.claim_and_board("bpleg", "w2", "f2.txt", "2\n");

    // Strip train_limits from state_ref payload to simulate a legacy pre-#26 concert state.
    let mut state_val = read_state_ref_json(&fx.repo, "bpleg");
    if let JsonValue::Object(ref mut obj) = state_val {
        obj.remove("train_limits");
    }
    let stripped = state_val.to_pretty_string();
    let blob_out = Command::new("git")
        .arg("-C")
        .arg(&fx.repo)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn hash-object");
    let mut blob_child = blob_out;
    blob_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(stripped.as_bytes())
        .expect("write blob");
    let blob_res = blob_child.wait_with_output().expect("wait blob");
    assert!(blob_res.status.success());
    let blob_oid = String::from_utf8_lossy(&blob_res.stdout).trim().to_owned();

    let mut tree_child = Command::new("git")
        .arg("-C")
        .arg(&fx.repo)
        .arg("mktree")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mktree");
    tree_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(format!("100644 blob {blob_oid}\tpayload.json\n").as_bytes())
        .expect("write mktree");
    let tree_res = tree_child.wait_with_output().expect("wait mktree");
    assert!(tree_res.status.success());
    let tree_oid = String::from_utf8_lossy(&tree_res.stdout).trim().to_owned();

    let commit_out = Command::new("git")
        .arg("-C")
        .arg(&fx.repo)
        .args([
            "commit-tree",
            &tree_oid,
            "-m",
            "legacy state without train_limits",
        ])
        .output()
        .expect("commit-tree");
    assert!(commit_out.status.success());
    let commit_oid = String::from_utf8_lossy(&commit_out.stdout)
        .trim()
        .to_owned();
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.repo)
            .args([
                "update-ref",
                "refs/symphony/concerts/bpleg/state",
                &commit_oid
            ])
            .status()
            .expect("update-ref")
            .success()
    );

    let blocked = run_cli(&fx.repo, &["flip-train", "--concert", "bpleg"]);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(stderr_str(&blocked).contains("max_in_flight_trains (1)"));
}

#[test]
fn concurrent_flip_train_at_cap_minus_one_allows_exactly_one_under_git_locks() {
    // Oracle: Issue #26 Stress — two concurrent flip-train calls at max - 1 allow exactly one flip.
    let fx = BpFixture::new("concurrent");
    let init = fx.init_concert("bpconc", Some("2"));
    assert_eq!(init.status.code(), Some(0));

    // Reach in_flight_trains.len() == 1 == max_in_flight_trains - 1.
    fx.claim_and_board("bpconc", "w1", "f1.txt", "1\n");
    assert_eq!(
        run_cli(&fx.repo, &["flip-train", "--concert", "bpconc"])
            .status
            .code(),
        Some(0)
    );
    fx.claim_and_board("bpconc", "w2", "f2.txt", "2\n");

    let spawn_flip = |holder: &str| {
        Command::new(cli_bin())
            .current_dir(&fx.repo)
            .args(["flip-train", "--concert", "bpconc", "--json"])
            .env("SYMPHONY_NOW", FIXED_NOW)
            .env("SYMPHONY_HOLDER", holder)
            .env("SYMPHONY_LOCK_TTL", "30")
            .env("SYMPHONY_LOCK_WAIT", "15")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn concurrent flip-train")
    };

    let c1 = spawn_flip("conc-w1");
    let c2 = spawn_flip("conc-w2");
    let o1 = c1.wait_with_output().expect("wait c1");
    let o2 = c2.wait_with_output().expect("wait c2");

    let mut codes = [o1.status.code(), o2.status.code()];
    codes.sort();
    assert_eq!(
        codes,
        [Some(0), Some(1)],
        "expected exactly one success and one refusal; o1={:?} ({}), o2={:?} ({})",
        o1.status.code(),
        stderr_str(&o1),
        o2.status.code(),
        stderr_str(&o2)
    );

    let st = parse_stdout_json(&run_cli(
        &fx.repo,
        &["status", "--concert", "bpconc", "--json"],
    ));
    assert_eq!(
        st.get("in_flight_trains")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(2),
        "in_flight_trains must never exceed cap 2"
    );
    assert_eq!(
        st.get("active_train")
            .and_then(|v| v.get("slug"))
            .and_then(JsonValue::as_str),
        Some("c")
    );
}

#[test]
fn mark_landed_on_active_train_does_not_block_subsequent_flip_trains() {
    // Oracle: PR #30 PRRT_kwDOWkppNc7KLXNL — landing active train a directly, then flipping a -> b
    // and b -> c must succeed with default max_in_flight_trains = 1.
    let fx = BpFixture::new("landed-active");
    let init = fx.init_concert("bpland", None);
    assert_eq!(init.status.code(), Some(0));

    // Board #1 on active train a, merge a into main, record READY review, and mark-landed a directly.
    fx.claim_and_board("bpland", "w1", "f1.txt", "1\n");
    let a_head = rev_parse(&fx.repo, "refs/heads/train/bpland/a");
    let rev = run_cli(
        &fx.repo,
        &[
            "record-review",
            "--concert",
            "bpland",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &a_head,
        ],
    );
    assert_eq!(rev.status.code(), Some(0), "stderr: {}", stderr_str(&rev));
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.repo)
            .args(["merge", "--no-ff", "--no-edit", "train/bpland/a"])
            .status()
            .expect("git merge")
            .success()
    );
    let land_a = run_cli(
        &fx.repo,
        &[
            "mark-landed",
            "--concert",
            "bpland",
            "--train",
            "a",
            "--base-ref",
            "main",
        ],
    );
    assert_eq!(
        land_a.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&land_a)
    );

    // Flip a -> b: in_flight_trains remains empty because a was already landed.
    let flip_ab = run_cli(&fx.repo, &["flip-train", "--concert", "bpland", "--json"]);
    assert_eq!(
        flip_ab.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&flip_ab)
    );
    let st_ab = parse_stdout_json(&run_cli(
        &fx.repo,
        &["status", "--concert", "bpland", "--json"],
    ));
    assert_eq!(
        st_ab
            .get("in_flight_trains")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(0)
    );

    // Board #2 on b and flip b -> c: succeeds under default cap 1!
    fx.claim_and_board("bpland", "w2", "f2.txt", "2\n");
    let flip_bc = run_cli(&fx.repo, &["flip-train", "--concert", "bpland", "--json"]);
    assert_eq!(
        flip_bc.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&flip_bc)
    );
}
