//! Black-box CLI integration tests for `git symphony record-review` and live `review_current`
//! reporting in `git symphony status`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "CLI integration tests assert end-to-end process behavior loudly"
)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW_1: &str = "2026-12-29T18:00:00Z";
const FIXED_NOW_2: &str = "2026-12-29T18:05:00Z";
const DEMO_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-review-{label}-{pid}-{id}"));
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
    run_cli_with_now(cwd, args, FIXED_NOW_1)
}

fn run_cli_with_now(cwd: &Path, args: &[&str], now: &str) -> Output {
    Command::new(cli_bin())
        .current_dir(cwd)
        .args(args)
        .env("SYMPHONY_NOW", now)
        .env("SYMPHONY_HOLDER", "review-test")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "10")
        .output()
        .expect("execute git-symphony")
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0, got {:?}; stderr: {}",
        out.status.code(),
        stderr_str(out)
    );
    parse_json(&stdout_str(out)).expect("stdout must contain valid JSON")
}

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("execute git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8 git output")
        .trim()
        .to_owned()
}

fn init_git_repo(dir: &Path, object_format: Option<&str>) {
    fs::create_dir_all(dir).expect("mkdir repo");
    let mut cmd = Command::new("git");
    cmd.args(["init", "-q", "-b", "main"]);
    if let Some(fmt) = object_format {
        cmd.arg(format!("--object-format={fmt}"));
    }
    assert!(cmd.arg(dir).status().expect("git init").success());
    git_ok(dir, &["config", "user.name", "symphony-test"]);
    git_ok(
        dir,
        &["config", "user.email", "symphony-test@example.invalid"],
    );
    fs::write(dir.join("README.txt"), "seed\n").expect("write README");
    git_ok(dir, &["add", "README.txt"]);
    git_ok(dir, &["commit", "-qm", "initial commit"]);
}

fn commit_file(wt: &Path, file: &str, contents: &str, msg: &str) -> String {
    fs::write(wt.join(file), contents).expect("write file");
    git_ok(wt, &["add", "--", file]);
    git_ok(wt, &["commit", "-qm", msg]);
    git_ok(wt, &["rev-parse", "--verify", "HEAD"])
}

fn write_demo_dag_and_plan(dag_path: &Path, plan_path: &Path) {
    let dag = format!(
        r#"{{
  "_schema": {{ "id": "taskalisk.dag", "version": "1.0.0" }},
  "artifact_hash": "{DEMO_HASH}",
  "source": {{ "repository": "example/demo", "roots": [] }},
  "nodes": [
    {{ "id": "example/demo#1", "title": "Task 1", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/demo#2", "title": "Task 2", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }}
  ],
  "edges": {{ "declared": [], "reduced": [], "redundant": [], "completed": [] }},
  "waves": [],
  "frontier": ["example/demo#1", "example/demo#2"],
  "critical_path": ["example/demo#1"]
}}"#
    );
    let plan = format!(
        concat!(
            r#"{{"_schema":{{"id":"taskalisk.plan","version":"1.5.0"}},"event":"plan","t":1798470000000,"seq":1,"run":"01TEST00000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"{hash}"}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.frontier_node","version":"1.1.0"}},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TEST00000000000000000001","rank":1,"wave":0,"id":"example/demo#1","title":"Task 1","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.frontier_node","version":"1.1.0"}},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01TEST00000000000000000001","rank":2,"wave":0,"id":"example/demo#2","title":"Task 2","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.batch","version":"1.1.0"}},"event":"batch","t":1798470000003,"seq":4,"run":"01TEST00000000000000000001","members":["example/demo#1","example/demo#2"],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}}"#,
            "\n"
        ),
        hash = DEMO_HASH
    );
    fs::write(dag_path, dag).expect("write dag");
    fs::write(plan_path, plan).expect("write plan");
}

fn init_concert_fixture(
    tmp: &TempDir,
    cid: &str,
    object_format: Option<&str>,
) -> (PathBuf, PathBuf, PathBuf) {
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    init_git_repo(&repo, object_format);
    write_demo_dag_and_plan(&dag, &plan);

    let init = run_cli(
        &repo,
        &[
            "init",
            "--concert",
            cid,
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        init.status.code(),
        Some(0),
        "init failed: {}",
        stderr_str(&init)
    );
    let train_wt = wt.join(cid).join("train-a");
    (repo, wt, train_wt)
}

fn board_task_on_active_train(repo: &Path, cid: &str, file: &str, content: &str) -> String {
    let claim = run_cli(
        repo,
        &[
            "claim-next",
            "--concert",
            cid,
            "--holder",
            "rev-w1",
            "--json",
        ],
    );
    assert_eq!(
        claim.status.code(),
        Some(0),
        "claim-next failed: {}",
        stderr_str(&claim)
    );
    let cjson = parse_stdout_json(&claim);
    let issue = cjson
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let wt = PathBuf::from(
        cjson
            .get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    let branch = cjson
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();
    commit_file(&wt, file, content, &format!("implement {issue}"));
    let merge = run_cli(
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
        merge.status.code(),
        Some(0),
        "merge-to-train failed: {}",
        stderr_str(&merge)
    );
    parse_stdout_json(&merge)
        .get("merge_sha")
        .and_then(JsonValue::as_str)
        .expect("merge_sha")
        .to_owned()
}

fn write_json_ref(repo: &Path, reference: &str, payload: &str) {
    let mut hash = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn hash-object");
    hash.stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{payload}\n").as_bytes())
        .unwrap();
    let blob_out = hash.wait_with_output().unwrap();
    assert!(blob_out.status.success());
    let blob = String::from_utf8(blob_out.stdout)
        .unwrap()
        .trim()
        .to_owned();

    let mut mktree = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["mktree"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mktree");
    mktree
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("100644 blob {blob}\tpayload.json\n").as_bytes())
        .unwrap();
    let tree_out = mktree.wait_with_output().unwrap();
    assert!(tree_out.status.success());
    let tree = String::from_utf8(tree_out.stdout)
        .unwrap()
        .trim()
        .to_owned();

    let commit = git_ok(repo, &["commit-tree", &tree, "-m", "seed legacy state"]);
    git_ok(repo, &["update-ref", reference, &commit]);
}

#[test]
fn record_review_golden_changes_required_then_ready_and_staleness_on_new_commit() {
    // Oracle: Issue #12 golden test plan — CHANGES_REQUIRED -> READY -> review_current: true -> new commit -> review_current: false.
    let tmp = TempDir::new("golden");
    let (repo, _wt, train_wt) = init_concert_fixture(&tmp, "c", None);

    // State ref initialized with empty train_reviews: {}.
    let raw_state = git_ok(
        &repo,
        &["show", "refs/symphony/concerts/c/state:payload.json"],
    );
    let state_json = parse_json(&raw_state).expect("valid state json");
    assert_eq!(
        state_json
            .get("train_reviews")
            .and_then(JsonValue::as_object)
            .map(std::collections::BTreeMap::len),
        Some(0)
    );

    // Initial status before any review: latest_review null, review_current false.
    let st0 = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "c", "--json"]));
    assert_eq!(
        st0.get("active_train").and_then(|t| t.get("latest_review")),
        Some(&JsonValue::Null)
    );
    assert_eq!(
        st0.get("active_train")
            .and_then(|t| t.get("review_current"))
            .and_then(JsonValue::as_bool),
        Some(false)
    );

    let head1 = commit_file(&train_wt, "work.txt", "v1\n", "commit on train a");

    // Record CHANGES_REQUIRED with --evidence.
    let rev1 = parse_stdout_json(&run_cli_with_now(
        &repo,
        &[
            "record-review",
            "--concert",
            "c",
            "--train",
            "train/c/a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "CHANGES_REQUIRED",
            "--sha",
            &head1,
            "--evidence",
            "https://example.invalid/pr/1#comment-1",
            "--json",
        ],
        FIXED_NOW_1,
    ));
    assert_eq!(
        rev1.get("event").and_then(JsonValue::as_str),
        Some("record-review")
    );
    assert_eq!(
        rev1.get("concert_id").and_then(JsonValue::as_str),
        Some("c")
    );
    assert_eq!(rev1.get("train").and_then(JsonValue::as_str), Some("a"));
    assert_eq!(
        rev1.get("train_branch").and_then(JsonValue::as_str),
        Some("train/c/a")
    );
    assert_eq!(
        rev1.get("reviewer").and_then(JsonValue::as_str),
        Some("baker-street")
    );
    assert_eq!(
        rev1.get("verdict").and_then(JsonValue::as_str),
        Some("CHANGES_REQUIRED")
    );
    assert_eq!(
        rev1.get("sha").and_then(JsonValue::as_str),
        Some(head1.as_str())
    );
    assert_eq!(
        rev1.get("evidence").and_then(JsonValue::as_str),
        Some("https://example.invalid/pr/1#comment-1")
    );
    assert_eq!(
        rev1.get("recorded_at").and_then(JsonValue::as_str),
        Some(FIXED_NOW_1)
    );
    assert_eq!(
        rev1.get("review_current").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(rev1.get("epoch").and_then(JsonValue::as_u64), Some(2));

    // Record READY without --evidence (optional).
    let rev2 = parse_stdout_json(&run_cli_with_now(
        &repo,
        &[
            "record-review",
            "--concert",
            "c",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &head1,
            "--json",
        ],
        FIXED_NOW_2,
    ));
    assert_eq!(
        rev2.get("verdict").and_then(JsonValue::as_str),
        Some("READY")
    );
    assert_eq!(rev2.get("evidence"), Some(&JsonValue::Null));
    assert_eq!(rev2.get("epoch").and_then(JsonValue::as_u64), Some(3));

    // Status --json shows READY, review_current: true, and append-only list of 2 entries.
    let st_ready = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "c", "--json"]));
    let active = st_ready.get("active_train").expect("active_train");
    assert_eq!(
        active.get("head_sha").and_then(JsonValue::as_str),
        Some(head1.as_str())
    );
    assert_eq!(
        active.get("review_current").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        active
            .get("latest_review")
            .and_then(|r| r.get("verdict"))
            .and_then(JsonValue::as_str),
        Some("READY")
    );
    assert_eq!(
        active
            .get("latest_review")
            .and_then(|r| r.get("sha"))
            .and_then(JsonValue::as_str),
        Some(head1.as_str())
    );
    let history = st_ready
        .get("train_reviews")
        .and_then(|m| m.get("a"))
        .and_then(JsonValue::as_array)
        .expect("train_reviews.a array");
    assert_eq!(history.len(), 2);
    assert_eq!(
        history[0].get("verdict").and_then(JsonValue::as_str),
        Some("CHANGES_REQUIRED")
    );
    assert_eq!(
        history[1].get("verdict").and_then(JsonValue::as_str),
        Some("READY")
    );

    // Append a new commit to the train -> status immediately flips review_current to false!
    let head2 = commit_file(&train_wt, "extra.txt", "v2\n", "post-review commit");
    let st_stale = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "c", "--json"]));
    let active_stale = st_stale.get("active_train").expect("active_train");
    assert_eq!(
        active_stale.get("head_sha").and_then(JsonValue::as_str),
        Some(head2.as_str())
    );
    assert_eq!(
        active_stale
            .get("review_current")
            .and_then(JsonValue::as_bool),
        Some(false)
    );
    assert_eq!(
        active_stale
            .get("latest_review")
            .and_then(|r| r.get("sha"))
            .and_then(JsonValue::as_str),
        Some(head1.as_str())
    );
}

#[test]
fn record_review_resolves_short_and_full_sha_in_sha1_and_sha256_repos() {
    // Oracle: Issue #12 edges — short SHA vs full SHA in both SHA-1 (40-hex) and SHA-256 (64-hex) repos.
    for (label, fmt, expected_len) in [
        ("sha1", Some("sha1"), 40usize),
        ("sha256", Some("sha256"), 64usize),
    ] {
        let tmp = TempDir::new(label);
        let (repo, _wt, train_wt) = init_concert_fixture(&tmp, "h1", fmt);
        let full_head = commit_file(&train_wt, "f.txt", "data\n", "work");
        assert_eq!(full_head.len(), expected_len);
        let short_head: String = full_head.chars().take(10).collect();

        // Short SHA resolves to full OID.
        let r_short = parse_stdout_json(&run_cli(
            &repo,
            &[
                "record-review",
                "--concert",
                "h1",
                "--train",
                "a",
                "--reviewer",
                "baker-street",
                "--verdict",
                "INVESTIGATION_REQUIRED",
                "--sha",
                &short_head,
                "--json",
            ],
        ));
        assert_eq!(
            r_short.get("sha").and_then(JsonValue::as_str),
            Some(full_head.as_str())
        );

        // Full SHA also succeeds.
        let r_full = parse_stdout_json(&run_cli(
            &repo,
            &[
                "record-review",
                "--concert",
                "h1",
                "--train",
                "a",
                "--reviewer",
                "baker-street",
                "--verdict",
                "READY",
                "--sha",
                &full_head,
                "--json",
            ],
        ));
        assert_eq!(
            r_full.get("sha").and_then(JsonValue::as_str),
            Some(full_head.as_str())
        );

        let st = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "h1", "--json"]));
        assert_eq!(
            st.get("active_train")
                .and_then(|t| t.get("review_current"))
                .and_then(JsonValue::as_bool),
            Some(true)
        );
    }
}

fn board_one_issue(repo: &Path, cid: &str, holder: &str, file: &str) -> String {
    let claim = parse_stdout_json(&run_cli(
        repo,
        &["claim-next", "--concert", cid, "--holder", holder, "--json"],
    ));
    let issue = claim
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let wt = PathBuf::from(
        claim
            .get("worktree")
            .and_then(JsonValue::as_str)
            .expect("worktree"),
    );
    let branch = claim
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("branch")
        .to_owned();
    commit_file(&wt, file, "boarded work\n", &format!("implement {issue}"));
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
    parse_stdout_json(&board)
        .get("merge_sha")
        .and_then(JsonValue::as_str)
        .expect("merge_sha")
        .to_owned()
}

#[test]
fn record_review_supports_in_flight_trains_and_tracks_their_staleness_independently() {
    // Oracle: Issue #12 acceptance — record-review & status work on active AND in-flight trains.
    let tmp = TempDir::new("inflight");
    let (repo, _wt, train_a_wt) = init_concert_fixture(&tmp, "fl1", None);
    let head_a = board_one_issue(&repo, "fl1", "w1", "a.txt");

    // Flip train a -> b so a becomes in-flight and b becomes active.
    let flip = run_cli(&repo, &["flip-train", "--concert", "fl1", "--json"]);
    assert_eq!(flip.status.code(), Some(0));

    // Record review for in-flight train a.
    let rev_a = parse_stdout_json(&run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "fl1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &head_a,
            "--json",
        ],
    ));
    assert_eq!(rev_a.get("train").and_then(JsonValue::as_str), Some("a"));

    let st1 = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "fl1", "--json"]));
    let inflight = st1
        .get("in_flight_trains")
        .and_then(JsonValue::as_array)
        .expect("in_flight_trains");
    assert_eq!(inflight.len(), 1);
    assert_eq!(
        inflight[0]
            .get("review_current")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        inflight[0]
            .get("latest_review")
            .and_then(|r| r.get("verdict"))
            .and_then(JsonValue::as_str),
        Some("READY")
    );
    assert_eq!(
        st1.get("active_train")
            .and_then(|t| t.get("review_current"))
            .and_then(JsonValue::as_bool),
        Some(false)
    );

    // Append a commit to in-flight train a -> in_flight_trains[0].review_current flips to false.
    let _head_a2 = commit_file(&train_a_wt, "a2.txt", "fixup\n", "fixup on a");
    let st2 = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "fl1", "--json"]));
    let inflight2 = st2
        .get("in_flight_trains")
        .and_then(JsonValue::as_array)
        .expect("in_flight_trains");
    assert_eq!(
        inflight2[0]
            .get("review_current")
            .and_then(JsonValue::as_bool),
        Some(false)
    );
}

#[test]
fn record_review_refuses_mismatched_sha_invalid_verdict_unknown_or_landed_train_and_missing_branch()
{
    // Oracle: Issue #12 acceptance & known failure modes — all domain refusals exit 1 without mutating state.
    let tmp = TempDir::new("refusals");
    let (repo, _wt, train_wt) = init_concert_fixture(&tmp, "ref1", None);
    let main_head = git_ok(&repo, &["rev-parse", "--verify", "refs/heads/main"]);
    let train_head = board_task_on_active_train(&repo, "ref1", "a.txt", "v1\n");
    let state_before = git_ok(&repo, &["rev-parse", "refs/symphony/concerts/ref1/state"]);

    // 1. Mismatched SHA (valid commit on main, not train HEAD) -> exit 1
    let mismatch = run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "ref1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &main_head,
        ],
    );
    assert_eq!(mismatch.status.code(), Some(1));
    assert!(stderr_str(&mismatch).contains("does not match"));

    // 2. Unresolvable SHA -> exit 1
    let unresolvable = run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "ref1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            "deadbeef0000",
        ],
    );
    assert_eq!(unresolvable.status.code(), Some(1));

    // 3. Invalid verdict strings -> exit 1
    for bad_verdict in ["APPROVED", "ready", "BLOCK", ""] {
        let bad_v = run_cli(
            &repo,
            &[
                "record-review",
                "--concert",
                "ref1",
                "--train",
                "a",
                "--reviewer",
                "baker-street",
                "--verdict",
                bad_verdict,
                "--sha",
                &train_head,
            ],
        );
        assert_eq!(
            bad_v.status.code(),
            Some(1),
            "verdict '{bad_verdict}' must exit 1, stderr: {}",
            stderr_str(&bad_v)
        );
    }

    // 4. Unknown train slug -> exit 1
    let unknown = run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "ref1",
            "--train",
            "zzz",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &train_head,
        ],
    );
    assert_eq!(unknown.status.code(), Some(1));
    assert!(stderr_str(&unknown).contains("not found"));

    // State ref completely untouched after all refusals!
    assert_eq!(
        git_ok(&repo, &["rev-parse", "refs/symphony/concerts/ref1/state"]),
        state_before
    );

    // 5. Missing train branch ref -> fail closed with exit 1!
    // Flip a -> b, merge train/ref1/a to main so mark-landed (#13) can verify ancestry later,
    // then delete train/ref1/a's branch ref cleanly.
    assert_eq!(
        run_cli(&repo, &["flip-train", "--concert", "ref1"])
            .status
            .code(),
        Some(0)
    );
    git_ok(
        &repo,
        &["merge", "--no-ff", "-m", "land train a", "train/ref1/a"],
    );
    git_ok(
        &repo,
        &["worktree", "remove", "--force", train_wt.to_str().unwrap()],
    );
    git_ok(&repo, &["branch", "-D", "train/ref1/a"]);
    let state_before_missing = git_ok(&repo, &["rev-parse", "refs/symphony/concerts/ref1/state"]);
    let missing_br = run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "ref1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &train_head,
        ],
    );
    assert_eq!(missing_br.status.code(), Some(1));
    assert!(stderr_str(&missing_br).contains("does not exist"));
    assert_eq!(
        git_ok(&repo, &["rev-parse", "refs/symphony/concerts/ref1/state"]),
        state_before_missing
    );

    // 6. Already-landed train -> exit 1!
    assert_eq!(
        run_cli(&repo, &["mark-landed", "--concert", "ref1", "--train", "a"])
            .status
            .code(),
        Some(0)
    );
    let state_after_land = git_ok(&repo, &["rev-parse", "refs/symphony/concerts/ref1/state"]);
    let landed_refusal = run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "ref1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &train_head,
        ],
    );
    assert_eq!(landed_refusal.status.code(), Some(1));
    assert!(stderr_str(&landed_refusal).contains("already landed"));
    assert_eq!(
        git_ok(&repo, &["rev-parse", "refs/symphony/concerts/ref1/state"]),
        state_after_land
    );
}

#[test]
fn record_review_backward_compatible_with_legacy_state_without_train_reviews() {
    // Oracle: Issue #12 safe intermediate state — legacy state refs without train_reviews work seamlessly.
    let tmp = TempDir::new("legacy");
    let (repo, _wt, train_wt) = init_concert_fixture(&tmp, "leg1", None);
    let train_head = commit_file(&train_wt, "leg.txt", "ok\n", "commit");

    // Strip train_reviews from the state ref to simulate a pre-#12 concert.
    let cur_state = git_ok(
        &repo,
        &["show", "refs/symphony/concerts/leg1/state:payload.json"],
    );
    let mut obj = parse_json(&cur_state)
        .expect("json")
        .as_object()
        .expect("obj")
        .clone();
    obj.remove("train_reviews");
    write_json_ref(
        &repo,
        "refs/symphony/concerts/leg1/state",
        &JsonValue::Object(obj).to_pretty_string(),
    );

    let st = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "leg1", "--json"]));
    assert_eq!(
        st.get("active_train")
            .and_then(|t| t.get("review_current"))
            .and_then(JsonValue::as_bool),
        Some(false)
    );
    assert_eq!(
        st.get("active_train").and_then(|t| t.get("latest_review")),
        Some(&JsonValue::Null)
    );

    let rec = parse_stdout_json(&run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "leg1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "BLOCKED",
            "--sha",
            &train_head,
            "--json",
        ],
    ));
    assert_eq!(
        rec.get("verdict").and_then(JsonValue::as_str),
        Some("BLOCKED")
    );
    let st2 = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "leg1", "--json"]));
    assert_eq!(
        st2.get("active_train")
            .and_then(|t| t.get("review_current"))
            .and_then(JsonValue::as_bool),
        Some(true)
    );
}

#[test]
fn record_review_usage_help_and_human_output_format() {
    // Oracle: Issue #12 Docs and changelog — main --help and record-review --help plus usage exit 2.
    let tmp = TempDir::new("usage");
    let (repo, _wt, train_wt) = init_concert_fixture(&tmp, "u1", None);
    let train_head = commit_file(&train_wt, "u.txt", "ok\n", "commit");

    let top_help = run_cli(&repo, &["--help"]);
    assert_eq!(top_help.status.code(), Some(0));
    assert!(stdout_str(&top_help).contains("record-review"));

    let cmd_help = run_cli(&repo, &["record-review", "--help"]);
    assert_eq!(cmd_help.status.code(), Some(0));
    assert!(stdout_str(&cmd_help).contains("usage: git symphony record-review"));

    // Missing required flags exit 2.
    for args in [
        &["record-review"][..],
        &["record-review", "--concert", "u1"][..],
        &["record-review", "--concert", "u1", "--train", "a"][..],
        &[
            "record-review",
            "--concert",
            "u1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
        ][..],
        &[
            "record-review",
            "--concert",
            "u1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
        ][..],
        &[
            "record-review",
            "--concert",
            "u1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &train_head,
            "--bogus",
        ][..],
    ] {
        let out = run_cli(&repo, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {args:?}, got {:?}",
            out.status.code()
        );
    }

    // Human output for record-review and status.
    let human = run_cli(
        &repo,
        &[
            "record-review",
            "--concert",
            "u1",
            "--train",
            "a",
            "--reviewer",
            "baker-street",
            "--verdict",
            "READY",
            "--sha",
            &train_head,
            "--evidence",
            "receipt://123",
        ],
    );
    assert_eq!(human.status.code(), Some(0));
    let human_txt = stdout_str(&human);
    assert!(human_txt.contains("baker-street"));
    assert!(human_txt.contains("READY"));
    assert!(human_txt.contains(&train_head));
    assert!(human_txt.contains("receipt://123"));

    let st_human = run_cli(&repo, &["status", "--concert", "u1"]);
    assert_eq!(st_human.status.code(), Some(0));
    let st_txt = stdout_str(&st_human);
    assert!(st_txt.contains("READY"));
    assert!(st_txt.contains("current"));
}

#[test]
fn record_review_and_merge_to_train_serialize_cleanly_under_git_locks() {
    // Oracle: Issue #12 stress test plan — concurrent record-review and merge-to-train serialize under git-locks;
    // a review against a pre-merge SHA is NEVER reported review_current: true after the merge lands.
    let tmp = TempDir::new("concurrent");
    let (repo, _wt, train_wt) = init_concert_fixture(&tmp, "conc1", None);
    let pre_merge_head = commit_file(&train_wt, "base.txt", "seed\n", "train base");

    // Claim task #1 and commit work on its worker branch.
    let claim = parse_stdout_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "conc1",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    let task_wt = PathBuf::from(claim.get("worktree").and_then(JsonValue::as_str).unwrap());
    let task_branch = claim
        .get("branch")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    commit_file(&task_wt, "task1.txt", "implemented\n", "implement #1");

    let repo_a = repo.clone();
    let repo_b = repo.clone();
    let sha_clone = pre_merge_head.clone();
    let br_clone = task_branch;

    let t_review = thread::spawn(move || {
        run_cli(
            &repo_a,
            &[
                "record-review",
                "--concert",
                "conc1",
                "--train",
                "a",
                "--reviewer",
                "baker-street",
                "--verdict",
                "READY",
                "--sha",
                &sha_clone,
                "--json",
            ],
        )
    });
    let t_merge = thread::spawn(move || {
        run_cli(
            &repo_b,
            &[
                "merge-to-train",
                "--concert",
                "conc1",
                "--issue",
                "1",
                "--branch",
                &br_clone,
                "--json",
            ],
        )
    });

    let rev_out = t_review.join().expect("review thread");
    let merge_out = t_merge.join().expect("merge thread");

    // merge-to-train must always succeed; record-review either won before merge (exit 0) or lost to merge (exit 1).
    assert_eq!(
        merge_out.status.code(),
        Some(0),
        "merge-to-train failed: {}",
        stderr_str(&merge_out)
    );
    assert!(
        matches!(rev_out.status.code(), Some(0 | 1)),
        "unexpected record-review exit {:?}: {}",
        rev_out.status.code(),
        stderr_str(&rev_out)
    );

    // Regardless of serialization order, status MUST report review_current: false against the post-merge HEAD!
    let post_merge_head = git_ok(&train_wt, &["rev-parse", "--verify", "HEAD"]);
    assert_ne!(post_merge_head, pre_merge_head);
    let st = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "conc1", "--json"]));
    assert_eq!(
        st.get("active_train")
            .and_then(|t| t.get("head_sha"))
            .and_then(JsonValue::as_str),
        Some(post_merge_head.as_str())
    );
    assert_eq!(
        st.get("active_train")
            .and_then(|t| t.get("review_current"))
            .and_then(JsonValue::as_bool),
        Some(false),
        "pre-merge review must NEVER be current after merge-to-train lands"
    );
}
