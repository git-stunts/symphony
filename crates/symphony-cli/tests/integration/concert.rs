//! End-to-end CLI integration tests for `git-symphony` concert lifecycle commands:
//! `init`, `status`, `frontier`, `resume`, `refresh-dag`, `sync`, and `cleanup`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "integration test scenarios assert end-to-end CLI flows and fail loudly"
)]

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-cli-concert-{label}-{pid}-{id}"));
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

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_git-symphony")
}

fn run_sym(cwd: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .current_dir(cwd)
        .env("SYMPHONY_NOW", "1798470000")
        .env("SYMPHONY_HOLDER", "test-worker")
        .args(args)
        .output()
        .expect("execute git-symphony")
}

fn run_sym_with_env(cwd: &Path, args: &[&str], envs: &[(&str, &OsStr)]) -> Output {
    let mut cmd = Command::new(bin());
    cmd.current_dir(cwd)
        .env("SYMPHONY_NOW", "1798470000")
        .env("SYMPHONY_HOLDER", "test-worker")
        .args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("execute git-symphony")
}

fn run_git(cwd: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("execute git")
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = run_git(cwd, args);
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

fn ref_exists(repo: &Path, reference: &str) -> bool {
    run_git(repo, &["show-ref", "--verify", "--quiet", reference])
        .status
        .success()
}

fn setup_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("mkdir repo");
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.name", "Symphony Test"]);
    git_ok(
        dir,
        &["config", "user.email", "symphony-test@example.invalid"],
    );
    fs::write(dir.join("README.txt"), "hello symphony\n").expect("write README");
    git_ok(dir, &["add", "README.txt"]);
    git_ok(dir, &["commit", "-qm", "initial commit"]);
}

fn write_json_ref(repo: &Path, reference: &str, payload: &str) -> String {
    let mut child = Command::new("git")
        .current_dir(repo)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn hash-object");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(format!("{payload}\n").as_bytes())
        .expect("write blob");
    let blob_res = child.wait_with_output().expect("wait hash-object");
    assert!(blob_res.status.success());
    let blob_oid = String::from_utf8(blob_res.stdout)
        .expect("utf8")
        .trim()
        .to_owned();

    let mut mktree = Command::new("git")
        .current_dir(repo)
        .args(["mktree"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn mktree");
    mktree
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(format!("100644 blob {blob_oid}\tpayload.json\n").as_bytes())
        .expect("write tree");
    let tree_res = mktree.wait_with_output().expect("wait mktree");
    assert!(tree_res.status.success());
    let tree_oid = String::from_utf8(tree_res.stdout)
        .expect("utf8")
        .trim()
        .to_owned();

    let commit_oid = git_ok(repo, &["commit-tree", &tree_oid, "-m", "test fixture ref"]);
    git_ok(repo, &["update-ref", reference, &commit_oid]);
    commit_oid
}

const DEMO_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn write_demo_dag_and_plan(dag_path: &Path, plan_path: &Path) {
    let dag = format!(
        r#"{{
  "_schema": {{ "id": "taskalisk.dag", "version": "1.0.0" }},
  "artifact_hash": "{DEMO_HASH}",
  "source": {{ "repository": "example/demo", "roots": ["example/demo#100"] }},
  "nodes": [
    {{ "id": "example/demo#1", "title": "Foundation API", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/demo#2", "title": "Service layer", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/demo#3", "title": "CLI flag", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/demo#4", "title": "Integration test", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false }}
  ],
  "edges": {{
    "declared": [
      {{ "from": "example/demo#1", "to": "example/demo#2" }},
      {{ "from": "example/demo#2", "to": "example/demo#4" }},
      {{ "from": "example/demo#3", "to": "example/demo#4" }}
    ],
    "reduced": [
      {{ "from": "example/demo#1", "to": "example/demo#2" }},
      {{ "from": "example/demo#2", "to": "example/demo#4" }},
      {{ "from": "example/demo#3", "to": "example/demo#4" }}
    ],
    "redundant": [],
    "completed": []
  }},
  "waves": [],
  "frontier": ["example/demo#1", "example/demo#3"],
  "critical_path": ["example/demo#1", "example/demo#2", "example/demo#4"]
}}"#
    );
    let plan = format!(
        concat!(
            r#"{{"_schema":{{"id":"taskalisk.plan","version":"1.5.0"}},"event":"plan","t":1798470000000,"seq":1,"run":"01TEST00000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"{hash}"}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.frontier_node","version":"1.1.0"}},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TEST00000000000000000001","rank":1,"wave":0,"id":"example/demo#1","title":"Foundation API","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.frontier_node","version":"1.1.0"}},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01TEST00000000000000000001","rank":2,"wave":0,"id":"example/demo#3","title":"CLI flag","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.node","version":"1.1.0"}},"event":"node","t":1798470000003,"seq":4,"run":"01TEST00000000000000000001","wave":1,"id":"example/demo#2","title":"Service layer","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.node","version":"1.1.0"}},"event":"node","t":1798470000004,"seq":5,"run":"01TEST00000000000000000001","wave":2,"id":"example/demo#4","title":"Integration test","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.batch","version":"1.1.0"}},"event":"batch","t":1798470000005,"seq":6,"run":"01TEST00000000000000000001","members":["example/demo#1","example/demo#3"],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}}"#,
            "\n"
        ),
        hash = DEMO_HASH
    );
    fs::write(dag_path, dag).expect("write dag");
    fs::write(plan_path, plan).expect("write plan");
}

fn parse_stdout_json(out: &Output) -> JsonValue {
    assert!(
        out.status.success(),
        "expected exit 0, got {:?}; stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout.clone()).expect("utf8 stdout");
    parse_json(&text).expect("valid json stdout")
}

#[test]
fn golden_concert_lifecycle_init_status_frontier_refresh_resume_sync_cleanup() {
    // Oracle: test/test_symphony.sh & test/test_multi_concert.sh concert lifecycle JSON + human output parity.
    let tmp = TempDir::new("golden");
    let bare = tmp.path().join("origin.git");
    let repo = tmp.path().join("repo");
    let clone_b = tmp.path().join("clone-b");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let dag2 = tmp.path().join("dag2.json");
    let plan = tmp.path().join("plan.jsonl");
    let plan_cap = tmp.path().join("plan-cap.jsonl");

    git_ok(
        tmp.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    setup_repo(&repo);
    git_ok(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_ok(&repo, &["push", "-q", "-u", "origin", "main"]);
    git_ok(
        tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            clone_b.to_str().unwrap(),
        ],
    );
    git_ok(&clone_b, &["config", "user.name", "Clone B"]);
    git_ok(
        &clone_b,
        &["config", "user.email", "clone-b@example.invalid"],
    );

    write_demo_dag_and_plan(&dag, &plan);

    // 1. init --json
    let init_out = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "c1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--remote",
            "origin",
            "--json",
        ],
    );
    let init_json = parse_stdout_json(&init_out);
    assert_eq!(
        init_json.get("event").and_then(JsonValue::as_str),
        Some("init")
    );
    assert_eq!(
        init_json.get("concert_id").and_then(JsonValue::as_str),
        Some("c1")
    );
    assert_eq!(
        init_json.get("execution_repo").and_then(JsonValue::as_str),
        Some("example/demo")
    );
    assert_eq!(
        init_json
            .get("admission_complete")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(init_json.get("epoch").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(
        init_json.get("frontier_count").and_then(JsonValue::as_u64),
        Some(2)
    );
    assert_eq!(
        init_json
            .get("active_train")
            .and_then(|t| t.get("branch"))
            .and_then(JsonValue::as_str),
        Some("train/c1/a")
    );
    assert!(
        init_json
            .get("refs")
            .and_then(|r| r.get("state"))
            .and_then(JsonValue::as_str)
            .is_some()
    );
    assert!(wt.join("c1/train-a").is_dir());

    // 2. status --json and human mode
    let st_json = parse_stdout_json(&run_sym(&repo, &["status", "--concert", "c1", "--json"]));
    assert_eq!(
        st_json.get("concert_id").and_then(JsonValue::as_str),
        Some("c1")
    );
    assert_eq!(
        st_json
            .get("admission_complete")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(st_json.get("epoch").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(
        st_json.get("all_claims_count").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert!(
        st_json
            .get("dag_sha256")
            .and_then(JsonValue::as_str)
            .is_some()
    );

    let st_human = run_sym(&repo, &["status", "--concert", "c1"]);
    assert_eq!(st_human.status.code(), Some(0));
    let st_txt = String::from_utf8_lossy(&st_human.stdout);
    assert!(st_txt.contains("Concert: c1 (epoch 1, repo example/demo)"));
    assert!(st_txt.contains("frontier_ready:   2 (withheld: 0)"));

    // 3. frontier --json and human mode
    let f_json = parse_stdout_json(&run_sym(&repo, &["frontier", "--concert", "c1", "--json"]));
    let f_ids: Vec<&str> = f_json
        .as_array()
        .expect("frontier array")
        .iter()
        .filter_map(|e| e.get("id").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(f_ids, vec!["example/demo#1", "example/demo#3"]);

    let f_human = run_sym(&repo, &["frontier", "--concert", "c1"]);
    assert_eq!(f_human.status.code(), Some(0));
    let f_txt = String::from_utf8_lossy(&f_human.stdout);
    assert!(f_txt.contains("1. example/demo#1 [wave=0 unlocks=1] Foundation API"));
    assert!(f_txt.contains("2. example/demo#3 [wave=0 unlocks=1] CLI flag"));

    // 4. refresh-dag updating title + merging unknown semaphore capacity
    let dag_src = fs::read_to_string(&dag).unwrap();
    fs::write(
        &dag2,
        dag_src.replace("Foundation API", "Foundation API (revised)"),
    )
    .unwrap();
    let plan_src = fs::read_to_string(&plan).unwrap();
    fs::write(
        &plan_cap,
        plan_src.replace(
            r#""semaphores_with_unknown_capacity_treated_as_1":[]"#,
            r#""semaphores_with_unknown_capacity_treated_as_1":["net"]"#,
        ),
    )
    .unwrap();

    let refresh_json = parse_stdout_json(&run_sym(
        &repo,
        &[
            "refresh-dag",
            "--concert",
            "c1",
            "--dag-file",
            dag2.to_str().unwrap(),
            "--plan-file",
            plan_cap.to_str().unwrap(),
            "--sem-capacity",
            "gpu=3",
            "--json",
        ],
    ));
    assert_eq!(
        refresh_json.get("event").and_then(JsonValue::as_str),
        Some("refresh-dag")
    );
    assert_eq!(
        refresh_json.get("epoch").and_then(JsonValue::as_u64),
        Some(2)
    );
    assert_eq!(
        refresh_json
            .get("admission_complete")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        refresh_json
            .get("frontier")
            .and_then(JsonValue::as_array)
            .and_then(|a| a.first())
            .and_then(|n| n.get("title"))
            .and_then(JsonValue::as_str),
        Some("Foundation API (revised)")
    );

    // Verify status merges dag.admission.sem_capacities (net=1) with state.sem_capacities (gpu=3).
    let st_after_ref = parse_stdout_json(&run_sym(&repo, &["status", "--concert", "c1", "--json"]));
    assert_eq!(
        st_after_ref
            .get("sem_capacities")
            .and_then(|m| m.get("gpu"))
            .and_then(JsonValue::as_u64),
        Some(3)
    );
    assert_eq!(
        st_after_ref
            .get("sem_capacities")
            .and_then(|m| m.get("net"))
            .and_then(JsonValue::as_u64),
        Some(1)
    );

    // 5. sync push from repo -> pull into clone_b
    let push_json = parse_stdout_json(&run_sym(
        &repo,
        &["sync", "--concert", "c1", "--direction", "push", "--json"],
    ));
    assert_eq!(
        push_json.get("event").and_then(JsonValue::as_str),
        Some("sync")
    );
    assert_eq!(
        push_json
            .get("pushed")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(3)
    );

    let pull_json = parse_stdout_json(&run_sym(
        &clone_b,
        &[
            "sync",
            "--concert",
            "c1",
            "--remote",
            "origin",
            "--direction",
            "pull",
            "--json",
        ],
    ));
    assert_eq!(
        pull_json
            .get("pulled")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(3)
    );

    // 6. Wipe train worktree and resume -> reattaches cleanly
    fs::remove_dir_all(wt.join("c1/train-a")).expect("wipe train worktree");
    let res_json = parse_stdout_json(&run_sym(&repo, &["resume", "--concert", "c1", "--json"]));
    assert_eq!(
        res_json.get("event").and_then(JsonValue::as_str),
        Some("resume")
    );
    assert_eq!(
        res_json
            .get("reconciled_trains")
            .and_then(JsonValue::as_array)
            .and_then(|a| a.first())
            .and_then(|t| t.get("status"))
            .and_then(JsonValue::as_str),
        Some("reattached")
    );
    assert!(wt.join("c1/train-a").is_dir());

    // 7. cleanup removes worktrees, concert branches, and concert refs
    let clean_json = parse_stdout_json(&run_sym(&repo, &["cleanup", "--concert", "c1", "--json"]));
    assert_eq!(
        clean_json.get("event").and_then(JsonValue::as_str),
        Some("cleanup")
    );
    assert_eq!(
        clean_json.get("cleaned").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert!(!ref_exists(&repo, "refs/symphony/concerts/c1/state"));
    assert!(!ref_exists(&repo, "refs/symphony/concerts/c1/dag"));
    assert!(!ref_exists(&repo, "refs/symphony/concerts/c1/discoveries"));
    assert!(!ref_exists(&repo, "refs/heads/train/c1/a"));
    assert!(!wt.join("c1/train-a").exists());
}

#[test]
fn adopt_train_boarded_validation_and_duplicate_sha_rejection() {
    // Oracle: test_symphony.sh & concert.sh --adopt-train + --boarded <issue>=<merge_sha> validation.
    let tmp = TempDir::new("adopt");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    setup_repo(&repo);
    write_demo_dag_and_plan(&dag, &plan);

    // Create adopted branch with a genuine merge commit and a non-merge commit.
    git_ok(&repo, &["checkout", "-q", "-b", "train/b"]);
    git_ok(&repo, &["checkout", "-q", "-b", "feat/one"]);
    fs::write(repo.join("one.txt"), "issue 1\n").unwrap();
    git_ok(&repo, &["add", "one.txt"]);
    git_ok(&repo, &["commit", "-qm", "feat one"]);
    let non_merge_sha = git_ok(&repo, &["rev-parse", "HEAD"]);
    git_ok(&repo, &["checkout", "-q", "train/b"]);
    git_ok(
        &repo,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "-m",
            "board #1",
            "feat/one",
        ],
    );
    let merge_sha_1 = git_ok(&repo, &["rev-parse", "HEAD"]);

    // Create an unrelated merge commit on another branch (not an ancestor of train/b).
    git_ok(&repo, &["checkout", "-q", "main"]);
    git_ok(&repo, &["checkout", "-q", "-b", "other-branch"]);
    git_ok(&repo, &["checkout", "-q", "-b", "feat/other"]);
    fs::write(repo.join("other.txt"), "other\n").unwrap();
    git_ok(&repo, &["add", "other.txt"]);
    git_ok(&repo, &["commit", "-qm", "feat other"]);
    git_ok(&repo, &["checkout", "-q", "other-branch"]);
    git_ok(
        &repo,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "-m",
            "other merge",
            "feat/other",
        ],
    );
    let unrelated_merge_sha = git_ok(&repo, &["rev-parse", "HEAD"]);
    git_ok(&repo, &["checkout", "-q", "main"]);

    // 1. --boarded <issue>=<sha> without --adopt-train exits 2.
    let no_adopt = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "ad0",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--boarded",
            &format!("1={merge_sha_1}"),
        ],
    );
    assert_eq!(no_adopt.status.code(), Some(2));

    // 2. Non-merge commit SHA rejected with exit 1.
    let not_merge = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "ad1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--adopt-train",
            "train/b",
            "--boarded",
            &format!("1={non_merge_sha}"),
        ],
    );
    assert_eq!(not_merge.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&not_merge.stderr).contains("not a merge commit"));

    // 3. Merge SHA not an ancestor of adopted train rejected with exit 1.
    let not_anc = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "ad2",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--adopt-train",
            "train/b",
            "--boarded",
            &format!("1={unrelated_merge_sha}"),
        ],
    );
    assert_eq!(not_anc.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&not_anc.stderr).contains("not an ancestor"));

    // 4. Duplicate boarded merge SHA rejected with exit 1.
    let dup_sha = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "ad3",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--adopt-train",
            "train/b",
            "--boarded",
            &format!("1={merge_sha_1},3={merge_sha_1}"),
        ],
    );
    assert_eq!(dup_sha.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&dup_sha.stderr).contains("duplicate --boarded merge SHA"));

    // 5. Valid --adopt-train + --boarded 1=<merge_sha>,3 succeeds and unlocks #2 immediately.
    let ok_json = parse_stdout_json(&run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "ad4",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--adopt-train",
            "train/b",
            "--boarded",
            &format!("1={merge_sha_1},3"),
            "--json",
        ],
    ));
    assert_eq!(
        ok_json
            .get("active_train")
            .and_then(|t| t.get("slug"))
            .and_then(JsonValue::as_str),
        Some("b")
    );
    assert_eq!(
        ok_json
            .get("active_train")
            .and_then(|t| t.get("adopted"))
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    let frontier_ids: Vec<&str> = ok_json
        .get("frontier")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("id").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(frontier_ids, vec!["example/demo#2"]);

    // Cleanup must preserve the adopted train/b branch.
    let clean = run_sym(&repo, &["cleanup", "--concert", "ad4"]);
    assert_eq!(clean.status.code(), Some(0));
    assert!(ref_exists(&repo, "refs/heads/train/b"));
    assert!(!ref_exists(&repo, "refs/symphony/concerts/ad4/state"));
}

#[test]
fn failed_init_cas_and_worktree_rollback_allows_retry_and_preserves_adopted_branch() {
    // Oracle: test_symphony.sh test_issue9_* — transactional init rollback on CAS & worktree failure.
    let tmp = TempDir::new("rollback");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    write_demo_dag_and_plan(&dag, &plan);

    // (a) CAS failure on discoveries ref rolls back dag ref and creates zero train branch/worktree.
    let repo1 = tmp.path().join("repo1");
    let wt1 = tmp.path().join("wt1");
    setup_repo(&repo1);
    let head1 = git_ok(&repo1, &["rev-parse", "HEAD"]);
    git_ok(
        &repo1,
        &[
            "update-ref",
            "refs/symphony/concerts/cas1/discoveries",
            &head1,
        ],
    );
    let fail1 = run_sym(
        &repo1,
        &[
            "init",
            "--concert",
            "cas1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt1.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(fail1.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&fail1.stderr).contains("atomic CAS update failed"),
        "stderr was: {}",
        String::from_utf8_lossy(&fail1.stderr)
    );
    assert!(!ref_exists(&repo1, "refs/heads/train/cas1/a"));
    assert!(!wt1.join("cas1/train-a").exists());
    assert!(!ref_exists(&repo1, "refs/symphony/concerts/cas1/dag"));
    assert!(!ref_exists(&repo1, "refs/symphony/concerts/cas1/state"));
    assert!(ref_exists(
        &repo1,
        "refs/symphony/concerts/cas1/discoveries"
    ));

    // Clear stale ref and retry init with same concert id -> succeeds.
    git_ok(
        &repo1,
        &[
            "update-ref",
            "-d",
            "refs/symphony/concerts/cas1/discoveries",
            &head1,
        ],
    );
    let retry1 = parse_stdout_json(&run_sym(
        &repo1,
        &[
            "init",
            "--concert",
            "cas1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt1.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(
        retry1
            .get("active_train")
            .and_then(|t| t.get("branch"))
            .and_then(JsonValue::as_str),
        Some("train/cas1/a")
    );

    // (b) Occupied worktree path rolls back all 3 refs, preserves occupant file, leaves no branch.
    let repo2 = tmp.path().join("repo2");
    let wt2 = tmp.path().join("wt2");
    setup_repo(&repo2);
    fs::create_dir_all(wt2.join("wtfail")).unwrap();
    fs::write(wt2.join("wtfail/train-a"), "occupant\n").unwrap();
    let fail2 = run_sym(
        &repo2,
        &[
            "init",
            "--concert",
            "wtfail",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt2.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(fail2.status.code(), Some(1));
    assert!(!ref_exists(&repo2, "refs/heads/train/wtfail/a"));
    assert!(!ref_exists(&repo2, "refs/symphony/concerts/wtfail/dag"));
    assert!(!ref_exists(
        &repo2,
        "refs/symphony/concerts/wtfail/discoveries"
    ));
    assert!(!ref_exists(&repo2, "refs/symphony/concerts/wtfail/state"));
    assert_eq!(
        fs::read_to_string(wt2.join("wtfail/train-a")).unwrap(),
        "occupant\n"
    );

    // (c) --adopt-train rollback NEVER deletes adopted branch on worktree failure.
    let repo3 = tmp.path().join("repo3");
    let wt3 = tmp.path().join("wt3");
    setup_repo(&repo3);
    git_ok(&repo3, &["checkout", "-q", "-b", "train/keep-me"]);
    fs::write(repo3.join("keep.txt"), "keep\n").unwrap();
    git_ok(&repo3, &["add", "keep.txt"]);
    git_ok(&repo3, &["commit", "-qm", "keep"]);
    let keep_sha = git_ok(&repo3, &["rev-parse", "refs/heads/train/keep-me"]);
    git_ok(&repo3, &["checkout", "-q", "main"]);
    fs::create_dir_all(wt3.join("adfail")).unwrap();
    fs::write(wt3.join("adfail/train-keep-me"), "occupant\n").unwrap();

    let fail3 = run_sym(
        &repo3,
        &[
            "init",
            "--concert",
            "adfail",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt3.to_str().unwrap(),
            "--adopt-train",
            "train/keep-me",
        ],
    );
    assert_eq!(fail3.status.code(), Some(1));
    assert!(ref_exists(&repo3, "refs/heads/train/keep-me"));
    assert_eq!(
        git_ok(&repo3, &["rev-parse", "refs/heads/train/keep-me"]),
        keep_sha
    );
    assert!(!ref_exists(&repo3, "refs/symphony/concerts/adfail/state"));
}

#[test]
fn cleanup_refuses_active_claim_unless_forced() {
    // Oracle: test_symphony.sh test_cleanup_guards_active_claims_and_prunes_finished.
    let tmp = TempDir::new("cleanup-claim");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    setup_repo(&repo);
    write_demo_dag_and_plan(&dag, &plan);

    let init_res = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "cl1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
        ],
    );
    assert_eq!(init_res.status.code(), Some(0));

    // Seed an active claim ref belonging to concert cl1.
    let claim_payload = format!(
        r#"{{"schema_version":2,"issue":"example/demo#1","issue_num":1,"title":"Foundation API","concert_id":"cl1","holder":"w1","branch":"symphony/cl1/example/demo/issue-1","worktree":"{}/cl1/example--demo--issue-1","holds":[],"meters":[],"claimed_at":"2026-12-28T00:00:00Z","base_train":"train/cl1/a"}}"#,
        wt.display()
    );
    write_json_ref(
        &repo,
        "refs/symphony/claims/q/example/demo/1",
        &claim_payload,
    );

    // Without --force -> refused with exit 1.
    let refused = run_sym(&repo, &["cleanup", "--concert", "cl1"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("active claim"));
    assert!(ref_exists(&repo, "refs/symphony/concerts/cl1/state"));

    // With --force -> succeeds and deletes both concert refs and claim ref.
    let forced = parse_stdout_json(&run_sym(
        &repo,
        &["cleanup", "--concert", "cl1", "--force", "--json"],
    ));
    assert_eq!(
        forced.get("cleaned").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert!(!ref_exists(&repo, "refs/symphony/claims/q/example/demo/1"));
    assert!(!ref_exists(&repo, "refs/symphony/concerts/cl1/state"));
}

#[test]
fn multi_clone_sync_detects_diverged_refs_and_fails_closed() {
    // Oracle: concert.sh locked_sync divergence check (exit 1).
    let tmp = TempDir::new("sync-conflict");
    let bare = tmp.path().join("origin.git");
    let clone_a = tmp.path().join("clone-a");
    let clone_b = tmp.path().join("clone-b");
    let wt_a = tmp.path().join("wt-a");
    let wt_b = tmp.path().join("wt-b");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");

    git_ok(
        tmp.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    setup_repo(&clone_a);
    git_ok(
        &clone_a,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    git_ok(&clone_a, &["push", "-q", "-u", "origin", "main"]);
    git_ok(
        tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            clone_b.to_str().unwrap(),
        ],
    );
    git_ok(&clone_b, &["config", "user.name", "Clone B"]);
    git_ok(
        &clone_b,
        &["config", "user.email", "clone-b@example.invalid"],
    );
    write_demo_dag_and_plan(&dag, &plan);

    // Initialize same concert independently in both clones (diverged root commits).
    assert_eq!(
        run_sym(
            &clone_a,
            &[
                "init",
                "--concert",
                "div1",
                "--dag-file",
                dag.to_str().unwrap(),
                "--plan-file",
                plan.to_str().unwrap(),
                "--worktrees",
                wt_a.to_str().unwrap(),
                "--remote",
                "origin",
            ],
        )
        .status
        .code(),
        Some(0)
    );
    assert_eq!(
        run_sym(
            &clone_b,
            &[
                "init",
                "--concert",
                "div1",
                "--dag-file",
                dag.to_str().unwrap(),
                "--plan-file",
                plan.to_str().unwrap(),
                "--worktrees",
                wt_b.to_str().unwrap(),
                "--remote",
                "origin",
            ],
        )
        .status
        .code(),
        Some(0)
    );

    // Clone A pushes first.
    assert_eq!(
        run_sym(
            &clone_a,
            &["sync", "--concert", "div1", "--direction", "push"],
        )
        .status
        .code(),
        Some(0)
    );

    // Clone B runs sync -> fails closed with exit 1 on diverged ref.
    let conflict = run_sym(&clone_b, &["sync", "--concert", "div1"]);
    assert_eq!(conflict.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("diverged"));
}

#[test]
fn ambiguous_multi_repo_dag_and_admission_policies_fail_closed() {
    // Oracle: test_repo_scope_and_claims.sh & test_resource_admission.sh.
    let tmp = TempDir::new("scope-adm");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let ambig_dag = tmp.path().join("ambig.json");
    let demo_dag = tmp.path().join("demo.json");
    let demo_plan = tmp.path().join("demo.jsonl");
    let bad_plan = tmp.path().join("bad.jsonl");
    let wrong_repo_dag = tmp.path().join("wrong.json");
    setup_repo(&repo);
    write_demo_dag_and_plan(&demo_dag, &demo_plan);

    fs::write(
        &ambig_dag,
        r#"{"nodes":[{"id":"x/one#42"},{"id":"x/two#42"}],"edges":{"declared":[]}}"#,
    )
    .unwrap();

    // 1. Ambiguous multi-repo DAG without --repo exits 2.
    let amb = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "amb1",
            "--dag-file",
            ambig_dag.to_str().unwrap(),
            "--allow-unadmitted-dag",
            "--worktrees",
            wt.to_str().unwrap(),
        ],
    );
    assert_eq!(amb.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&amb.stderr).contains("ambiguous execution scope"));

    // 2. Bare dag-file without --plan-file sets admission_complete: false in init and status.
    let bare_init = parse_stdout_json(&run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "bare1",
            "--dag-file",
            demo_dag.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(
        bare_init
            .get("admission_complete")
            .and_then(JsonValue::as_bool),
        Some(false)
    );
    let bare_st = parse_stdout_json(&run_sym(&repo, &["status", "--concert", "bare1", "--json"]));
    assert_eq!(
        bare_st
            .get("admission_complete")
            .and_then(JsonValue::as_bool),
        Some(false)
    );

    // 3. Mismatched artifact_hash in refresh-dag --plan-file exits 1.
    let plan_txt = fs::read_to_string(&demo_plan).unwrap();
    fs::write(
        &bad_plan,
        plan_txt.replace(
            DEMO_HASH,
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        ),
    )
    .unwrap();
    let bad_ref = run_sym(
        &repo,
        &[
            "refresh-dag",
            "--concert",
            "bare1",
            "--dag-file",
            demo_dag.to_str().unwrap(),
            "--plan-file",
            bad_plan.to_str().unwrap(),
        ],
    );
    assert_eq!(bad_ref.status.code(), Some(1));

    // 4. refresh-dag attempting to switch execution_repo exits 1.
    let dag_txt = fs::read_to_string(&demo_dag).unwrap();
    fs::write(
        &wrong_repo_dag,
        dag_txt.replace(
            r#""repository": "example/demo""#,
            r#""repository": "x/other""#,
        ),
    )
    .unwrap();
    let wrong_ref = run_sym(
        &repo,
        &[
            "refresh-dag",
            "--concert",
            "bare1",
            "--dag-file",
            wrong_repo_dag.to_str().unwrap(),
            "--allow-unadmitted-dag",
        ],
    );
    assert_eq!(wrong_ref.status.code(), Some(1));

    // 5. --plan-file without --dag-file exits 2.
    let plan_no_dag = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "badopt",
            "--plan-file",
            demo_plan.to_str().unwrap(),
        ],
    );
    assert_eq!(plan_no_dag.status.code(), Some(2));
}

#[test]
fn resume_reconciles_deleted_train_and_claim_worktrees_and_annotates_holds() {
    // Oracle: test_symphony.sh test_resume_reconciles_wiped_worktrees_and_reclaims_orphaned_claim
    // & test_ejection_holds.sh resume hold annotation.
    let tmp = TempDir::new("resume-stress");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let wt_new = tmp.path().join("wt-relocated");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    setup_repo(&repo);
    write_demo_dag_and_plan(&dag, &plan);

    assert_eq!(
        run_sym(
            &repo,
            &[
                "init",
                "--concert",
                "res1",
                "--dag-file",
                dag.to_str().unwrap(),
                "--plan-file",
                plan.to_str().unwrap(),
                "--worktrees",
                wt.to_str().unwrap(),
            ],
        )
        .status
        .code(),
        Some(0)
    );

    // Create a worker branch + worktree + claim ref, and record an ejection hold on #1.
    let claim_branch = "symphony/res1/example/demo/issue-1";
    let claim_wt = wt.join("res1/example--demo--issue-1");
    git_ok(
        &repo,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            claim_branch,
            claim_wt.to_str().unwrap(),
            "train/res1/a",
        ],
    );
    let claim_payload = format!(
        r#"{{"schema_version":2,"issue":"example/demo#1","issue_num":1,"title":"Foundation API","concert_id":"res1","holder":"w1","branch":"{claim_branch}","worktree":"{}","holds":[],"meters":[],"claimed_at":"2026-12-28T00:00:00Z","base_train":"train/res1/a"}}"#,
        claim_wt.display()
    );
    write_json_ref(
        &repo,
        "refs/symphony/claims/q/example/demo/1",
        &claim_payload,
    );

    // Inject an ejection hold into state for example/demo#1.
    let state_raw = git_ok(
        &repo,
        &["show", "refs/symphony/concerts/res1/state:payload.json"],
    );
    let mut state = symphony_core::model::ConcertState::from_json_str(&state_raw).unwrap();
    state.ejection_holds.insert(
        "example/demo#1".to_owned(),
        symphony_core::model::EjectionHold {
            issue: "example/demo#1".to_owned(),
            status: symphony_core::model::EjectionHoldStatus::Claimed,
            ejected_prerequisites: vec!["example/demo#0".to_owned()],
            reason: "prereq ejected".to_owned(),
            ticket_id: "D-001".to_owned(),
            held_at: "2026-12-28T00:00:00Z".to_owned(),
        },
    );
    write_json_ref(
        &repo,
        "refs/symphony/concerts/res1/state",
        &state.to_json_pretty(),
    );

    // Delete both the train worktree AND the claim worktree directories!
    fs::remove_dir_all(wt.join("res1")).expect("wipe concert worktrees");

    // Resume with --worktrees relocation.
    let res_json = parse_stdout_json(&run_sym(
        &repo,
        &[
            "resume",
            "--concert",
            "res1",
            "--worktrees",
            wt_new.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(res_json.get("epoch").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(
        res_json
            .get("reconciled_trains")
            .and_then(JsonValue::as_array)
            .and_then(|a| a.first())
            .and_then(|t| t.get("status"))
            .and_then(JsonValue::as_str),
        Some("reattached")
    );
    assert!(wt_new.join("res1/train-a").is_dir());

    let orphaned = res_json
        .get("orphaned_claims")
        .and_then(JsonValue::as_array)
        .expect("orphaned_claims array");
    assert_eq!(orphaned.len(), 1);
    assert_eq!(
        orphaned[0].get("issue").and_then(JsonValue::as_str),
        Some("example/demo#1")
    );
    assert_eq!(
        orphaned[0]
            .get("branch_exists")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        orphaned[0]
            .get("worktree_exists")
            .and_then(JsonValue::as_bool),
        Some(false)
    );
    assert!(
        orphaned[0]
            .get("ejection_hold")
            .and_then(JsonValue::as_object)
            .is_some()
    );
}

#[test]
fn live_taskalisk_planner_and_missing_git_locks_diagnostics() {
    // Oracle: test_resource_admission.sh live planner path & test_symphony.sh missing git-locks hint.
    let tmp = TempDir::new("deps");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    let fake_bin = tmp.path().join("fakebin");
    let args_log = tmp.path().join("taskalisk.args");
    setup_repo(&repo);
    fs::create_dir_all(&fake_bin).unwrap();
    write_demo_dag_and_plan(&dag, &plan);

    // Append artifact + bootstrap lines to plan so TaskaliskAdapter finds dag.json and receipt.
    let mut live_plan = fs::read_to_string(&plan).unwrap();
    let _ = writeln!(
        live_plan,
        r#"{{"_schema":{{"id":"parley.run.bootstrap","version":"1.1.1"}},"paths":{{"receipt":"{}"}}}}"#,
        plan.display()
    );
    let _ = writeln!(
        live_plan,
        r#"{{"_schema":{{"id":"taskalisk.artifact","version":"1.0.0"}},"kind":"graph","path":"{}"}}"#,
        dag.display()
    );
    let live_plan_path = tmp.path().join("live-plan.jsonl");
    fs::write(&live_plan_path, live_plan).unwrap();

    let fake_taskalisk = fake_bin.join("taskalisk");
    fs::write(
        &fake_taskalisk,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\ncat -- '{}'\n",
            args_log.display(),
            live_plan_path.display()
        ),
    )
    .unwrap();
    let mut perms = fs::metadata(&fake_taskalisk).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_taskalisk, perms).unwrap();

    let orig_path = std::env::var_os("PATH").unwrap_or_default();
    let mut combined_path = std::ffi::OsString::from(&fake_bin);
    combined_path.push(":");
    combined_path.push(&orig_path);

    let live_init = parse_stdout_json(&run_sym_with_env(
        &repo,
        &[
            "init",
            "--concert",
            "live1",
            "--roadmap",
            "example/demo#100",
            "--sem-capacity",
            "gpu=2",
            "--worktrees",
            wt.to_str().unwrap(),
            "--json",
        ],
        &[("PATH", combined_path.as_os_str())],
    ));
    assert_eq!(
        live_init
            .get("admission_complete")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    let recorded_args = fs::read_to_string(&args_log).unwrap();
    assert!(recorded_args.contains("--root example/demo#100"));
    assert!(recorded_args.contains("--sem-capacity gpu=2"));

    // Missing git-locks on PATH fails closed with exit 2 and install hint URL.
    let empty_bin = tmp.path().join("emptybin");
    fs::create_dir_all(&empty_bin).unwrap();
    let missing = run_sym_with_env(
        &repo,
        &["status", "--concert", "live1"],
        &[("PATH", empty_bin.as_os_str())],
    );
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("https://github.com/git-stunts/locks"),
        "stderr was: {}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

#[test]
fn concert_subcommand_help_and_invalid_arguments_match_bash_exit_codes() {
    // Oracle: lib/symphony/concert.sh --help & usage error exit codes.
    let tmp = TempDir::new("usage");
    for subcmd in [
        "init",
        "status",
        "frontier",
        "resume",
        "refresh-dag",
        "sync",
        "cleanup",
    ] {
        let help = run_sym(tmp.path(), &[subcmd, "--help"]);
        assert_eq!(
            help.status.code(),
            Some(0),
            "{subcmd} --help must exit 0; stderr={}",
            String::from_utf8_lossy(&help.stderr)
        );
        assert!(
            String::from_utf8_lossy(&help.stdout).contains("usage: git symphony"),
            "{subcmd} --help missing usage prefix"
        );

        let missing_concert = run_sym(tmp.path(), &[subcmd]);
        assert_eq!(
            missing_concert.status.code(),
            Some(2),
            "{subcmd} without --concert must exit 2"
        );

        let bad_cid = run_sym(tmp.path(), &[subcmd, "--concert", "../bad"]);
        assert_eq!(
            bad_cid.status.code(),
            Some(2),
            "{subcmd} with invalid concert id must exit 2"
        );
    }

    let bad_dir = run_sym(
        tmp.path(),
        &["sync", "--concert", "c1", "--direction", "sideways"],
    );
    assert_eq!(bad_dir.status.code(), Some(2));
}

#[test]
fn failed_init_dag_and_state_lock_cas_rollback_keeps_git_locks_healthy() {
    // Oracle: test_symphony.sh test_issue9_init_cas_failure parts (a) and (c).
    let tmp = TempDir::new("rollback-dag-state");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    write_demo_dag_and_plan(&dag, &plan);

    // (a) Stale dag ref blocks first CAS write without creating train branch or touching stale ref.
    let repo1 = tmp.path().join("repo1");
    let wt1 = tmp.path().join("wt1");
    setup_repo(&repo1);
    let head1 = git_ok(&repo1, &["rev-parse", "HEAD"]);
    git_ok(
        &repo1,
        &["update-ref", "refs/symphony/concerts/casdag/dag", &head1],
    );
    let fail_dag = run_sym(
        &repo1,
        &[
            "init",
            "--concert",
            "casdag",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt1.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(fail_dag.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&fail_dag.stderr).contains("atomic CAS update failed"));
    assert!(!ref_exists(&repo1, "refs/heads/train/casdag/a"));
    assert!(!wt1.join("casdag/train-a").exists());
    assert!(!ref_exists(
        &repo1,
        "refs/symphony/concerts/casdag/discoveries"
    ));
    assert!(!ref_exists(&repo1, "refs/symphony/concerts/casdag/state"));
    assert!(ref_exists(&repo1, "refs/symphony/concerts/casdag/dag"));

    // (c) Pre-existing state.lock fails 3rd CAS write, rolls back both dag and discoveries refs,
    //     and leaves git-locks doctor healthy.
    let repo2 = tmp.path().join("repo2");
    let wt2 = tmp.path().join("wt2");
    setup_repo(&repo2);
    let lock_dir = repo2.join(".git/refs/symphony/concerts/casstate");
    fs::create_dir_all(&lock_dir).unwrap();
    fs::write(lock_dir.join("state.lock"), "").unwrap();

    let fail_state = run_sym(
        &repo2,
        &[
            "init",
            "--concert",
            "casstate",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt2.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(fail_state.status.code(), Some(1));
    assert!(!ref_exists(&repo2, "refs/heads/train/casstate/a"));
    assert!(!wt2.join("casstate/train-a").exists());
    assert!(!ref_exists(&repo2, "refs/symphony/concerts/casstate/dag"));
    assert!(!ref_exists(
        &repo2,
        "refs/symphony/concerts/casstate/discoveries"
    ));
    assert!(!ref_exists(&repo2, "refs/symphony/concerts/casstate/state"));

    let doctor = Command::new("git-locks")
        .current_dir(&repo2)
        .env("GIT_LOCKS_STORE", "self")
        .arg("doctor")
        .output()
        .expect("run git-locks doctor");
    assert!(doctor.status.success());
    let doctor_json = parse_json(&String::from_utf8(doctor.stdout).unwrap()).unwrap();
    assert_eq!(
        doctor_json.get("healthy").and_then(JsonValue::as_bool),
        Some(true)
    );

    // Clear lock and retry init with same concert ID -> succeeds.
    fs::remove_file(lock_dir.join("state.lock")).unwrap();
    let ok = parse_stdout_json(&run_sym(
        &repo2,
        &[
            "init",
            "--concert",
            "casstate",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt2.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(
        ok.get("active_train")
            .and_then(|t| t.get("branch"))
            .and_then(JsonValue::as_str),
        Some("train/casstate/a")
    );
}

#[test]
fn human_output_parity_and_remote_claim_sync_across_clones() {
    // Oracle: lib/symphony/concert.sh human-mode output formatting & concert-scoped claim push/pull.
    let tmp = TempDir::new("human-sync");
    let bare = tmp.path().join("origin.git");
    let repo_a = tmp.path().join("clone-a");
    let repo_b = tmp.path().join("clone-b");
    let wt_a = tmp.path().join("wt-a");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");

    git_ok(
        tmp.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    setup_repo(&repo_a);
    git_ok(
        &repo_a,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    git_ok(&repo_a, &["push", "-q", "-u", "origin", "main"]);
    git_ok(
        tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            repo_b.to_str().unwrap(),
        ],
    );
    write_demo_dag_and_plan(&dag, &plan);

    let init_h = run_sym(
        &repo_a,
        &[
            "init",
            "--concert",
            "h1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt_a.to_str().unwrap(),
            "--remote",
            "origin",
        ],
    );
    assert_eq!(init_h.status.code(), Some(0));
    let init_txt = String::from_utf8_lossy(&init_h.stdout);
    assert!(init_txt.contains("Initialized concert h1 (epoch 1, repo example/demo)"));
    assert!(init_txt.contains("frontier:     2 ready task(s)"));

    let refresh_h = run_sym(
        &repo_a,
        &[
            "refresh-dag",
            "--concert",
            "h1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
        ],
    );
    assert_eq!(refresh_h.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&refresh_h.stdout)
            .contains("Refreshed DAG for concert h1 (epoch 2,")
    );

    let resume_h = run_sym(&repo_a, &["resume", "--concert", "h1"]);
    assert_eq!(resume_h.status.code(), Some(0));
    let res_txt = String::from_utf8_lossy(&resume_h.stdout);
    assert!(res_txt.contains("Resumed concert h1 (epoch 2)"));
    assert!(res_txt.contains("train [active] train/h1/a"));

    // Seed two claims: one belonging to h1, one belonging to other-concert.
    write_json_ref(
        &repo_a,
        "refs/symphony/claims/q/example/demo/1",
        r#"{"schema_version":2,"issue":"example/demo#1","issue_num":1,"title":"Foundation API","concert_id":"h1","holder":"w1","branch":"symphony/h1/example/demo/issue-1","worktree":"/tmp/wt1","holds":[],"meters":[],"claimed_at":"2026-12-28T00:00:00Z","base_train":"train/h1/a"}"#,
    );
    write_json_ref(
        &repo_a,
        "refs/symphony/claims/q/example/demo/3",
        r#"{"schema_version":2,"issue":"example/demo#3","issue_num":3,"title":"CLI flag","concert_id":"other","holder":"w2","branch":"symphony/other/example/demo/issue-3","worktree":"/tmp/wt3","holds":[],"meters":[],"claimed_at":"2026-12-28T00:00:00Z","base_train":"train/other/a"}"#,
    );

    // Sync push from repo_a pushes 3 concert refs + 1 h1 claim (NOT other's claim).
    let sync_h = run_sym(&repo_a, &["sync", "--concert", "h1", "--direction", "push"]);
    assert_eq!(sync_h.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&sync_h.stdout)
            .contains("Synced concert h1 with origin (pulled 0, pushed 4)")
    );
    assert!(ref_exists(&bare, "refs/symphony/claims/q/example/demo/1"));
    assert!(!ref_exists(&bare, "refs/symphony/claims/q/example/demo/3"));

    // Clone B pulls h1 concert refs + claim #1.
    let pull_b = parse_stdout_json(&run_sym(
        &repo_b,
        &[
            "sync",
            "--concert",
            "h1",
            "--remote",
            "origin",
            "--direction",
            "pull",
            "--json",
        ],
    ));
    assert_eq!(
        pull_b
            .get("pulled")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(4)
    );
    assert!(ref_exists(&repo_b, "refs/symphony/claims/q/example/demo/1"));

    // Empty frontier human message when both wave-0 tasks are claimed.
    let f_empty = run_sym(&repo_a, &["frontier", "--concert", "h1"]);
    assert_eq!(f_empty.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&f_empty.stdout),
        "No ready tasks on frontier for concert h1\n"
    );

    // Forced cleanup human output.
    let clean_h = run_sym(&repo_a, &["cleanup", "--concert", "h1", "--force"]);
    assert_eq!(clean_h.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&clean_h.stdout),
        "Cleaned up concert h1\n"
    );
}

#[test]
fn init_normalizes_relative_and_symlinked_worktrees_so_cleanup_succeeds() {
    // Oracle: PR #29 review — `init --worktrees ../wt` and symlinked `link/../wt2` normalize
    // consistently so `cleanup` removes the train worktree and concert refs without exit 2.
    let tmp = TempDir::new("norm-wt");
    let repo = tmp.path().join("repo");
    setup_repo(&repo);
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    write_demo_dag_and_plan(&dag, &plan);

    // 1. Relative path with parent traversal: `../wt`
    let init_rel = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "rel1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            "../wt",
            "--json",
        ],
    );
    assert_eq!(
        init_rel.status.code(),
        Some(0),
        "init with ../wt failed: {}",
        String::from_utf8_lossy(&init_rel.stderr)
    );
    let init_json = parse_stdout_json(&init_rel);
    let stored_wt = init_json
        .get("active_train")
        .and_then(|t| t.get("worktree"))
        .and_then(JsonValue::as_str)
        .expect("active_train.worktree");
    assert!(
        !stored_wt.contains(".."),
        "stored active_train.worktree must be normalized without '..': {stored_wt}"
    );
    assert!(tmp.path().join("wt/rel1/train-a").is_dir());

    let clean_rel = run_sym(&repo, &["cleanup", "--concert", "rel1", "--json"]);
    assert_eq!(
        clean_rel.status.code(),
        Some(0),
        "cleanup after ../wt init failed: {}",
        String::from_utf8_lossy(&clean_rel.stderr)
    );
    assert!(!tmp.path().join("wt/rel1/train-a").exists());
    assert!(!ref_exists(&repo, "refs/symphony/concerts/rel1/state"));

    // 2. Symlinked parent traversal: `<tmp>/link/../wt2` where `<tmp>/link -> <tmp>/real/deep`
    //    must resolve following symlink semantics to `<tmp>/real/wt2`, NOT `<tmp>/wt2`.
    let real_deep = tmp.path().join("real/deep");
    fs::create_dir_all(&real_deep).expect("create real/deep");
    let link_path = tmp.path().join("link");
    std::os::unix::fs::symlink(&real_deep, &link_path).expect("create symlink");
    let sym_wt_arg = format!("{}/../wt2", link_path.display());

    let init_sym = run_sym(
        &repo,
        &[
            "init",
            "--concert",
            "symwt",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            &sym_wt_arg,
            "--json",
        ],
    );
    assert_eq!(
        init_sym.status.code(),
        Some(0),
        "init with symlink/../wt2 failed: {}",
        String::from_utf8_lossy(&init_sym.stderr)
    );
    assert!(
        tmp.path().join("real/wt2/symwt/train-a").is_dir(),
        "symlink parent traversal must resolve relative to symlink target"
    );
    assert!(
        !tmp.path().join("wt2").exists(),
        "must not resolve lexically past symlink"
    );

    let clean_sym = run_sym(&repo, &["cleanup", "--concert", "symwt", "--json"]);
    assert_eq!(
        clean_sym.status.code(),
        Some(0),
        "cleanup after symlink/../wt2 init failed: {}",
        String::from_utf8_lossy(&clean_sym.stderr)
    );
    assert!(!tmp.path().join("real/wt2/symwt/train-a").exists());
}
