//! Integration tests for worker execution commands:
//! `claim-next`, `merge-to-train`, `park`, `unpark`, and `reclaim` (`unclaim`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test code fails loudly and exercises multi-step CLI workflows"
)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use symphony_cli::adapters::{ClockAdapter, GitAdapter, WorktreeAddSpec};
use symphony_core::graph::{
    AdmissionPolicy, build_admission_from_dag_only, extract_plan_admission,
};
use symphony_core::json::{JsonValue, parse_json};
use symphony_core::model::{
    ConcertId, ConcertState, EjectionHold, EjectionHoldStatus, IssueId, PendingMergeIntent,
    ReviewPolicy, TaskaliskDag, TrainLimits, TrainSlug,
};
use symphony_core::state::{InitInput, init_concert};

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

const RESOURCE_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "7777777777777777777777777777777777777777777777777777777777777777",
  "source": { "repository": "example/res", "roots": [] },
  "nodes": [
    { "id": "example/res#1", "title": "GPU 1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/res#2", "title": "GPU 2", "state": "open", "status": "open", "wave": 0, "rank": 2 },
    { "id": "example/res#3", "title": "GPU sub", "state": "open", "status": "open", "wave": 0, "rank": 3 },
    { "id": "example/res#4", "title": "Docs parent", "state": "open", "status": "open", "wave": 0, "rank": 4 },
    { "id": "example/res#5", "title": "Docs child", "state": "open", "status": "open", "wave": 0, "rank": 5 },
    { "id": "example/res#6", "title": "Meter heavy", "state": "open", "status": "open", "wave": 0, "rank": 6 },
    { "id": "example/res#7", "title": "Meter light", "state": "open", "status": "open", "wave": 0, "rank": 7 },
    { "id": "example/res#8", "title": "Blocked status", "state": "open", "status": "blocked", "wave": 0, "rank": 8 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/res#1","example/res#2","example/res#3","example/res#4","example/res#5","example/res#6","example/res#7","example/res#8"],
  "critical_path": ["example/res#1"]
}"#;

const RESOURCE_PLAN: &str = concat!(
    r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"error_codes":[],"artifact_hash":"7777777777777777777777777777777777777777777777777777777777777777"}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#1","status":"open","holds":["device/gpu"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#2","status":"open","holds":["device/gpu"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#3","status":"open","holds":["device/gpu/0"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#4","status":"open","holds":["docs/"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#5","status":"open","holds":["docs/plans"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#6","status":"open","holds":[],"meters":[{"name":"gpu","slots":2}]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#7","status":"open","holds":[],"meters":[{"name":"gpu","slots":1}]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/res#8","status":"blocked","holds":[],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
    "\n"
);

const GPU_DAG_A: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "abababababababababababababababababababababababababababababababab",
  "source": { "repository": "example/gpu", "roots": [] },
  "nodes": [
    { "id": "example/gpu#1", "title": "GPU 1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/gpu#2", "title": "GPU 2", "state": "open", "status": "open", "wave": 0, "rank": 2 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/gpu#1", "example/gpu#2"],
  "critical_path": ["example/gpu#1"]
}"#;

const GPU_DAG_B: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "abababababababababababababababababababababababababababababababab",
  "source": { "repository": "example/gpu", "roots": [] },
  "nodes": [
    { "id": "example/gpu#1", "title": "GPU 1", "state": "open", "status": "open", "wave": 0, "rank": 2 },
    { "id": "example/gpu#2", "title": "GPU 2", "state": "open", "status": "open", "wave": 0, "rank": 1 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/gpu#2", "example/gpu#1"],
  "critical_path": ["example/gpu#2"]
}"#;

const GPU_PLAN: &str = concat!(
    r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"error_codes":[],"artifact_hash":"abababababababababababababababababababababababababababababababab"}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/gpu#1","status":"open","holds":["device/gpu"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/gpu#2","status":"open","holds":["device/gpu"],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
    "\n"
);

const REPO_ONE_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "5555555555555555555555555555555555555555555555555555555555555555",
  "source": { "repository": "x/one", "roots": [] },
  "nodes": [{ "id": "x/one#42", "title": "One #42", "state": "open", "status": "open", "wave": 0, "rank": 1 }],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["x/one#42"],
  "critical_path": ["x/one#42"]
}"#;

const REPO_ONE_PLAN: &str = concat!(
    r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"error_codes":[],"artifact_hash":"5555555555555555555555555555555555555555555555555555555555555555"}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"x/one#42","status":"open","holds":[],"meters":[]}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
    "\n"
);

const REPO_TWO_DAG: &str = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "6666666666666666666666666666666666666666666666666666666666666666",
  "source": { "repository": "x/two", "roots": [] },
  "nodes": [{ "id": "x/two#42", "title": "Two #42", "state": "open", "status": "open", "wave": 0, "rank": 1 }],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["x/two#42"],
  "critical_path": ["x/two#42"]
}"#;

const REPO_TWO_PLAN: &str = concat!(
    r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"error_codes":[],"artifact_hash":"6666666666666666666666666666666666666666666666666666666666666666"}"#,
    "\n",
    r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"x/two#42","status":"open","holds":[],"meters":[]}"#,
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
        let path = std::env::temp_dir().join(format!("symphony-worker-test-{label}-{pid}-{id}"));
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

fn fixed_clock() -> ClockAdapter {
    ClockAdapter::from_override("2026-12-28T00:00:00Z").expect("fixed clock")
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
    run_cli_with_env(cwd, args, &[])
}

fn run_cli_with_env(cwd: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-symphony"));
    cmd.current_dir(cwd)
        .args(args)
        .env("SYMPHONY_NOW", "2026-12-28T00:00:00Z")
        .env("SYMPHONY_LOCK_TTL", "60")
        .env("SYMPHONY_LOCK_WAIT", "30")
        .env_remove("SYMPHONY_HOLDER")
        .env_remove("SYMPHONY_TRAIN_MAX");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("git-symphony binary should execute")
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

fn unlocked_ids(val: &JsonValue) -> Vec<String> {
    val.get("newly_unlocked")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("id").and_then(JsonValue::as_str).map(str::to_owned))
        .collect()
}

fn claim_json(repo: &Path, concert: &str, holder: &str) -> (JsonValue, PathBuf, String) {
    let val = parse_stdout_json(&run_cli(
        repo,
        &[
            "claim-next",
            "--concert",
            concert,
            "--holder",
            holder,
            "--json",
        ],
    ));
    let wt = PathBuf::from(val.get("worktree").and_then(JsonValue::as_str).unwrap());
    let br = val
        .get("branch")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    (val, wt, br)
}

fn seed_concert(
    repo: &Path,
    wt_root: &Path,
    concert: &str,
    dag_json: &str,
    plan_ndjson: Option<&str>,
    sem_caps: BTreeMap<String, u64>,
    remote: Option<&str>,
) -> ConcertState {
    let git = GitAdapter::discover(repo, fixed_clock()).expect("discover git");
    let concert_id = ConcertId::parse(concert).expect("concert id");
    let slug = TrainSlug::parse("a").expect("slug");
    let train_branch = slug.branch_name(&concert_id);
    let wt_dir_str = wt_root.to_string_lossy().into_owned();
    let train_wt = slug.worktree_path(&wt_dir_str, &concert_id);

    fs::create_dir_all(wt_root.join(concert)).expect("mkdir concert wt");
    git.worktree_add(
        Path::new(&train_wt),
        &WorktreeAddSpec::NewBranch {
            branch: train_branch.clone(),
            start_point: String::from("main"),
        },
    )
    .expect("create train worktree");

    let dag = TaskaliskDag::from_json_str(dag_json).expect("parse dag");
    let admission = match plan_ndjson {
        Some(plan) => {
            extract_plan_admission(plan, &dag, &sem_caps, None).expect("extract plan admission")
        }
        None => build_admission_from_dag_only(&dag, &sem_caps, AdmissionPolicy::Strict),
    };

    let init = init_concert(
        InitInput {
            concert_id: concert_id.clone(),
            roadmap: None,
            explicit_repo: None,
            sem_capacities: sem_caps,
            worktrees_dir: wt_dir_str,
            remote: remote.map(str::to_owned),
            base_branch: String::from("main"),
            verify_cmd: None,
            train_slug: slug,
            train_branch,
            train_worktree: train_wt,
            adopted_train: false,
            boarded: Vec::new(),
            dag_source_kind: String::from(if plan_ndjson.is_some() {
                "dag-file+plan"
            } else {
                "dag-file"
            }),
            receipt: None,
            dag,
            admission,
            train_limits: TrainLimits::default(),
            review_policy: ReviewPolicy::default(),
            now: String::from("2026-12-28T00:00:00Z"),
        },
        &[],
        &[],
    )
    .expect("init_concert");

    git.ref_try_create_json_cas(
        &concert_id.dag_ref(),
        &init.dag_container.to_json().to_pretty_string(),
        "seed dag",
    )
    .expect("write dag ref");
    git.ref_try_create_json_cas(
        &concert_id.discoveries_ref(),
        &init.discoveries.to_json().to_pretty_string(),
        "seed discoveries",
    )
    .expect("write discoveries ref");
    git.ref_try_create_json_cas(
        &concert_id.state_ref(),
        &init.state.to_json_pretty(),
        "seed state",
    )
    .expect("write state ref");

    init.state
}

#[test]
fn claim_next_merge_to_train_unlocks_downstream_and_releases_claim() {
    // Oracle: test/test_symphony.sh test_init_frontier_claim_merge_unlocks_downstream.
    let tmp = TempDir::new("golden");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let state = seed_concert(
        &repo,
        &wt,
        "c1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");
    let train_wt = PathBuf::from(&state.active_train.worktree);
    let before_train = git
        .resolve_commit("HEAD", Some(&train_wt))
        .expect("train HEAD");

    let (c1, c1_wt, c1_br) = claim_json(&repo, "c1", "w1");
    assert_eq!(
        c1.get("event").and_then(JsonValue::as_str),
        Some("claim-next")
    );
    assert_eq!(
        c1.get("issue").and_then(JsonValue::as_str),
        Some("example/demo#1")
    );
    assert_eq!(c1.get("epoch").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(
        c1.get("resumed_branch").and_then(JsonValue::as_bool),
        Some(false)
    );

    commit_file_in_wt(&c1_wt, "api.txt", "api v1", "implement #1");
    let task_tip = git
        .resolve_commit(&format!("refs/heads/{c1_br}"), None)
        .expect("tip");

    let m1 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "c1",
            "--issue",
            "1",
            "--branch",
            &c1_br,
            "--train-max",
            "2",
            "--json",
        ],
    ));
    assert_eq!(m1.get("epoch").and_then(JsonValue::as_u64), Some(3));
    assert_eq!(
        m1.get("train_ready_to_depart").and_then(JsonValue::as_bool),
        Some(false)
    );
    assert_eq!(unlocked_ids(&m1), vec!["example/demo#2"]);
    let merge_sha = m1.get("merge_sha").and_then(JsonValue::as_str).unwrap();
    assert_eq!(
        git.commit_parents(merge_sha, Some(&train_wt)).unwrap(),
        vec![before_train, task_tip]
    );
    assert!(
        !git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );
    assert!(!c1_wt.exists());

    // Claim #3 in human mode and board to hit train-max 2.
    let c3_human = run_cli_with_env(
        &repo,
        &["claim-next", "--concert", "c1"],
        &[("SYMPHONY_HOLDER", "env-w2")],
    );
    assert_eq!(c3_human.status.code(), Some(0));
    let c3_text = String::from_utf8_lossy(&c3_human.stdout);
    assert!(c3_text.contains("Claimed example/demo#3 (epoch 4)"));
    assert!(c3_text.contains("holder:     env-w2"));

    let c3_payload = parse_json(
        &git.ref_read_json_required("refs/symphony/claims/q/example/demo/3")
            .unwrap(),
    )
    .unwrap();
    let c3_wt = PathBuf::from(
        c3_payload
            .get("worktree")
            .and_then(JsonValue::as_str)
            .unwrap(),
    );
    commit_file_in_wt(&c3_wt, "cli.txt", "cli flag", "implement #3");
    let m3 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "c1",
            "--issue",
            "3",
            "--train-max",
            "2",
            "--json",
        ],
    ));
    assert_eq!(
        m3.get("train_ready_to_depart").and_then(JsonValue::as_bool),
        Some(true)
    );

    // Retrying merge-to-train after completion refuses with exit 1.
    let retry = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "c1",
            "--issue",
            "3",
            "--json",
        ],
    );
    assert_eq!(retry.status.code(), Some(1));
}

#[test]
fn park_creates_discovery_ticket_with_evidence_and_unpark_resumes_preserved_branch() {
    // Oracle: test/test_symphony.sh test_park_discoveries_refresh_dag_and_unpark.
    let tmp = TempDir::new("park-unpark");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let ev = tmp.path().join("evidence.txt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt,
        "pk1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    fs::write(&ev, "x".repeat(20_000)).expect("write evidence");

    let (_, c1_wt, c1_br) = claim_json(&repo, "pk1", "w1");
    commit_file_in_wt(&c1_wt, "wip.txt", "partial work", "wip on #1");

    let parked = parse_stdout_json(&run_cli(
        &repo,
        &[
            "park",
            "--concert",
            "pk1",
            "--issue",
            "1",
            "--kind",
            "missing-edge",
            "--reason",
            "needs #3 first",
            "--evidence",
            ev.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(
        parked.get("event").and_then(JsonValue::as_str),
        Some("park")
    );
    let ticket = parked.get("ticket").unwrap();
    assert_eq!(ticket.get("id").and_then(JsonValue::as_str), Some("D-001"));
    assert_eq!(
        ticket
            .get("evidence")
            .and_then(JsonValue::as_str)
            .map(str::len),
        Some(16_384)
    );

    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");
    assert!(
        !git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );
    assert!(git.branch_exists(&c1_br).unwrap());

    assert_eq!(
        run_cli(&repo, &["unpark", "--concert", "pk1", "--issue", "3"])
            .status
            .code(),
        Some(1)
    );

    let unparked = parse_stdout_json(&run_cli(
        &repo,
        &[
            "unpark",
            "--concert",
            "pk1",
            "--issue",
            "1",
            "--reason",
            "DAG updated",
            "--json",
        ],
    ));
    assert_eq!(
        unparked.get("event").and_then(JsonValue::as_str),
        Some("unpark")
    );
    assert_eq!(
        unparked.get("reason").and_then(JsonValue::as_str),
        Some("DAG updated")
    );

    let (resumed, _, _) = claim_json(&repo, "pk1", "w2");
    assert_eq!(
        resumed.get("issue").and_then(JsonValue::as_str),
        Some("example/demo#1")
    );
    assert_eq!(
        resumed.get("resumed_branch").and_then(JsonValue::as_bool),
        Some(true)
    );
}

#[test]
fn reclaim_and_unclaim_alias_preserve_branch_and_guard_dirty_worktree_until_force() {
    // Oracle: lib/symphony/worker.sh locked_reclaim + bin/git-symphony `reclaim | unclaim`.
    let tmp = TempDir::new("reclaim");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt,
        "rc1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );

    let (_, c1_wt, c1_br) = claim_json(&repo, "rc1", "w1");
    commit_file_in_wt(&c1_wt, "saved.txt", "committed", "wip commit");
    fs::write(c1_wt.join("dirty.txt"), "uncommitted\n").expect("write dirty");

    let dirty_fail = run_cli(&repo, &["reclaim", "--concert", "rc1", "--issue", "1"]);
    assert_eq!(dirty_fail.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&dirty_fail.stderr).contains("uncommitted changes"));

    let rec = parse_stdout_json(&run_cli(
        &repo,
        &[
            "unclaim",
            "--concert",
            "rc1",
            "--issue",
            "1",
            "--reason",
            "worker crashed",
            "--force",
            "--json",
        ],
    ));
    assert_eq!(
        rec.get("event").and_then(JsonValue::as_str),
        Some("reclaim")
    );
    assert_eq!(
        rec.get("branch_preserved").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert!(!c1_wt.exists());

    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");
    assert!(git.branch_exists(&c1_br).unwrap());
    assert!(
        !git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );
}

#[test]
fn merge_to_train_refuses_equal_tip_and_strict_ancestor_preserving_claim_and_edits() {
    // Oracle: test/test_symphony.sh test_issue4_noop_merge_*.
    let tmp = TempDir::new("noop");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let state = seed_concert(
        &repo,
        &wt,
        "noop1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let train_wt = PathBuf::from(&state.active_train.worktree);
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");

    let (_, wt1, br1) = claim_json(&repo, "noop1", "w1");
    let (_, wt3, br3) = claim_json(&repo, "noop1", "w2");

    fs::write(wt1.join("draft.txt"), "wip draft\n").expect("write draft");
    let head_before = git.resolve_commit("HEAD", Some(&train_wt)).unwrap();
    let state_before = git.ref_oid("refs/symphony/concerts/noop1/state").unwrap();

    let eq_out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "noop1",
            "--issue",
            "1",
            "--branch",
            &br1,
        ],
    );
    assert_eq!(eq_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&eq_out.stderr).contains("no-op"));
    assert_eq!(
        git.resolve_commit("HEAD", Some(&train_wt)).unwrap(),
        head_before
    );
    assert_eq!(
        git.ref_oid("refs/symphony/concerts/noop1/state").unwrap(),
        state_before
    );
    assert_eq!(
        fs::read_to_string(wt1.join("draft.txt")).unwrap(),
        "wip draft\n"
    );
    assert!(
        git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );

    // Board #3 so #1 becomes a strict ancestor behind train HEAD.
    commit_file_in_wt(&wt3, "three.txt", "task 3", "implement #3");
    let m3 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "noop1",
            "--issue",
            "3",
            "--branch",
            &br3,
            "--json",
        ],
    ));
    let sha3 = m3.get("merge_sha").and_then(JsonValue::as_str).unwrap();
    let state_after_3 = git.ref_oid("refs/symphony/concerts/noop1/state").unwrap();

    let anc_out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "noop1",
            "--issue",
            "1",
            "--branch",
            &br1,
        ],
    );
    assert_eq!(anc_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&anc_out.stderr).contains("already an ancestor"));
    assert_eq!(git.resolve_commit("HEAD", Some(&train_wt)).unwrap(), sha3);
    assert_eq!(
        git.ref_oid("refs/symphony/concerts/noop1/state").unwrap(),
        state_after_3
    );
    assert!(
        git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );
}

#[test]
fn merge_to_train_fails_closed_when_active_train_worktree_is_dirty() {
    // Oracle: issue #22 Known failure modes — dirty active train worktree exits 1 before mutating anything.
    let tmp = TempDir::new("dirty-train");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let state = seed_concert(
        &repo,
        &wt,
        "dt1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let train_wt = PathBuf::from(&state.active_train.worktree);
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");

    let (_, wt1, br1) = claim_json(&repo, "dt1", "w1");
    commit_file_in_wt(&wt1, "ok.txt", "ok", "implement #1");
    fs::write(train_wt.join("stray.txt"), "dirty\n").expect("dirty train");

    let head_before = git.resolve_commit("HEAD", Some(&train_wt)).unwrap();
    let state_before = git.ref_oid("refs/symphony/concerts/dt1/state").unwrap();

    let out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dt1",
            "--issue",
            "1",
            "--branch",
            &br1,
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not clean"));
    assert_eq!(
        git.resolve_commit("HEAD", Some(&train_wt)).unwrap(),
        head_before
    );
    assert_eq!(
        git.ref_oid("refs/symphony/concerts/dt1/state").unwrap(),
        state_before
    );
    assert!(
        git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );
}

#[test]
fn merge_to_train_conflict_aborts_cleanly_and_preserves_claim() {
    // Oracle: test/test_symphony.sh test_merge_conflict_aborts_cleanly_and_preserves_claim.
    let tmp = TempDir::new("conflict");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let state = seed_concert(
        &repo,
        &wt,
        "conf1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let train_wt = PathBuf::from(&state.active_train.worktree);
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");

    let (_, wt1, br1) = claim_json(&repo, "conf1", "w1");
    let (_, wt3, br3) = claim_json(&repo, "conf1", "w2");
    commit_file_in_wt(&wt1, "README.txt", "from issue 1", "edit README #1");
    commit_file_in_wt(&wt3, "README.txt", "from issue 3", "edit README #3");

    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "conf1",
            "--issue",
            "1",
            "--branch",
            &br1,
            "--json",
        ],
    ));

    let conflict_out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "conf1",
            "--issue",
            "3",
            "--branch",
            &br3,
        ],
    );
    assert_eq!(conflict_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&conflict_out.stderr).contains("git merge --abort"));
    assert!(git.is_worktree_clean(&train_wt).unwrap());
    assert!(
        git.ref_exists("refs/symphony/claims/q/example/demo/3")
            .unwrap()
    );
    assert!(
        !git.ref_exists("refs/symphony/concerts/conf1/pending-merges/q/example/demo/3")
            .unwrap()
    );
}

#[test]
fn merge_to_train_refuses_active_ejection_hold_and_unsatisfied_prereq_preserving_work() {
    // Oracle: test/test_ejection_holds.sh test_issue1_held_downstream_claim_cannot_board_and_survives_resume.
    let tmp = TempDir::new("hold");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt,
        "eh1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");

    let (_, wt1, _) = claim_json(&repo, "eh1", "w1");
    commit_file_in_wt(&wt1, "one.txt", "one", "implement #1");
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "eh1",
            "--issue",
            "1",
            "--json",
        ],
    ));

    let _ = claim_json(&repo, "eh1", "w2");
    let (c2, wt2, br2) = claim_json(&repo, "eh1", "w3");
    assert_eq!(
        c2.get("issue").and_then(JsonValue::as_str),
        Some("example/demo#2")
    );
    commit_file_in_wt(&wt2, "two.txt", "two", "implement #2");

    let state_ref = "refs/symphony/concerts/eh1/state";
    let state_oid = git.ref_oid(state_ref).unwrap().unwrap();
    let mut state =
        ConcertState::from_json_str(&git.ref_read_json_required(state_ref).unwrap()).unwrap();
    state.ejection_holds.insert(
        String::from("example/demo#2"),
        EjectionHold {
            issue: String::from("example/demo#2"),
            status: EjectionHoldStatus::Claimed,
            ejected_prerequisites: vec![String::from("example/demo#1")],
            reason: String::from("prerequisite example/demo#1 ejected"),
            ticket_id: String::from("D-001"),
            held_at: String::from("2026-12-28T00:00:00Z"),
        },
    );
    git.ref_write_json_cas(
        state_ref,
        &state.to_json_pretty(),
        Some(&state_oid),
        "inject hold",
    )
    .unwrap();

    let held_out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "eh1",
            "--issue",
            "example/demo#2",
            "--branch",
            &br2,
        ],
    );
    assert_eq!(held_out.status.code(), Some(1));
    let held_err = String::from_utf8_lossy(&held_out.stderr);
    assert!(held_err.contains("active ejection hold"));
    assert!(held_err.contains("example/demo#1"));
    assert!(wt2.join("two.txt").exists());

    // Clearing the hold while #1 is unmerged still blocks due to unsatisfied prerequisite.
    let state_oid2 = git.ref_oid(state_ref).unwrap().unwrap();
    state.ejection_holds.clear();
    state.merged_tasks.clear();
    git.ref_write_json_cas(
        state_ref,
        &state.to_json_pretty(),
        Some(&state_oid2),
        "clear merged",
    )
    .unwrap();

    let unsat_out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "eh1",
            "--issue",
            "example/demo#2",
            "--branch",
            &br2,
        ],
    );
    assert_eq!(unsat_out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&unsat_out.stderr).contains("unsatisfied or held prerequisite")
    );
    assert!(
        git.ref_exists("refs/symphony/claims/q/example/demo/2")
            .unwrap()
    );
}

#[test]
fn merge_to_train_recovers_interrupted_boarding_via_pending_merge_without_double_merge() {
    // Oracle: test/test_symphony.sh test_issue4_and_5_interrupted_boarding_recovery_and_verified_adopted_eject.
    let tmp = TempDir::new("recover");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let state = seed_concert(
        &repo,
        &wt,
        "rec1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let train_wt = PathBuf::from(&state.active_train.worktree);
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");

    let (_, wt1, br1) = claim_json(&repo, "rec1", "w1");
    commit_file_in_wt(&wt1, "rec1.txt", "interrupted work", "implement #1");

    let before_sha = git.resolve_commit("HEAD", Some(&train_wt)).unwrap();
    let tip_sha = git
        .resolve_commit(&format!("refs/heads/{br1}"), None)
        .unwrap();
    let merge_msg = format!("symphony(rec1): board example/demo#1 ({br1})");
    let intent = PendingMergeIntent {
        schema_version: 1,
        concert_id: String::from("rec1"),
        train: String::from("a"),
        train_branch: String::from("train/rec1/a"),
        issue: String::from("example/demo#1"),
        branch: br1.clone(),
        before_train_sha: before_sha,
        task_tip_sha: tip_sha,
        merge_msg: merge_msg.clone(),
        created_at: String::from("2026-12-28T00:00:00Z"),
    };
    let pending_ref = IssueId::parse("example/demo#1")
        .unwrap()
        .pending_merge_ref(&ConcertId::parse("rec1").unwrap());
    git.ref_try_create_json_cas(
        &pending_ref,
        &intent.to_json().to_pretty_string(),
        "pending",
    )
    .unwrap();
    let landed_sha = git.merge_no_ff(&train_wt, &br1, &merge_msg).unwrap();

    let m_rec = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "rec1",
            "--issue",
            "1",
            "--branch",
            &br1,
            "--json",
        ],
    ));
    assert_eq!(
        m_rec.get("merge_sha").and_then(JsonValue::as_str),
        Some(landed_sha.as_str())
    );
    assert_eq!(
        git.resolve_commit("HEAD", Some(&train_wt)).unwrap(),
        landed_sha
    );
    assert!(!git.ref_exists(&pending_ref).unwrap());
    assert!(
        !git.ref_exists("refs/symphony/claims/q/example/demo/1")
            .unwrap()
    );
    assert_eq!(unlocked_ids(&m_rec), vec!["example/demo#2"]);

    assert_eq!(
        run_cli(
            &repo,
            &[
                "merge-to-train",
                "--concert",
                "rec1",
                "--issue",
                "1",
                "--branch",
                &br1
            ]
        )
        .status
        .code(),
        Some(1)
    );
}

#[test]
fn merge_to_train_clears_stale_pending_merge_when_prior_attempt_stopped_before_merge() {
    // Oracle: lib/symphony/worker.sh lines 376-379 — stale intent before merge is cleared and boarding proceeds.
    let tmp = TempDir::new("stale-pending");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let state = seed_concert(
        &repo,
        &wt,
        "stp1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    let train_wt = PathBuf::from(&state.active_train.worktree);
    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");

    let (_, wt1, br1) = claim_json(&repo, "stp1", "w1");
    commit_file_in_wt(&wt1, "work.txt", "fresh", "implement #1");
    let before_sha = git.resolve_commit("HEAD", Some(&train_wt)).unwrap();
    let tip_sha = git
        .resolve_commit(&format!("refs/heads/{br1}"), None)
        .unwrap();
    let pending_ref = IssueId::parse("example/demo#1")
        .unwrap()
        .pending_merge_ref(&ConcertId::parse("stp1").unwrap());
    let intent = PendingMergeIntent {
        schema_version: 1,
        concert_id: String::from("stp1"),
        train: String::from("a"),
        train_branch: String::from("train/stp1/a"),
        issue: String::from("example/demo#1"),
        branch: br1.clone(),
        before_train_sha: before_sha.clone(),
        task_tip_sha: tip_sha.clone(),
        merge_msg: format!("symphony(stp1): board example/demo#1 ({br1})"),
        created_at: String::from("2026-12-28T00:00:00Z"),
    };
    git.ref_try_create_json_cas(&pending_ref, &intent.to_json().to_pretty_string(), "stale")
        .unwrap();

    let merged = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "stp1",
            "--issue",
            "1",
            "--branch",
            &br1,
            "--json",
        ],
    ));
    let merge_sha = merged.get("merge_sha").and_then(JsonValue::as_str).unwrap();
    assert_eq!(
        git.commit_parents(merge_sha, Some(&train_wt)).unwrap(),
        vec![before_sha, tip_sha]
    );
    assert!(!git.ref_exists(&pending_ref).unwrap());
}

#[test]
fn claim_next_refuses_when_dag_admission_incomplete_creating_zero_orphans() {
    // Oracle: test/test_resource_admission.sh test_issue3_saved_dag_missing_admission_refusal_and_host_scope_holds.
    let tmp = TempDir::new("incomplete-adm");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt,
        "bare1",
        STANDARD_DAG,
        None,
        BTreeMap::new(),
        None,
    );

    let out = run_cli(
        &repo,
        &["claim-next", "--concert", "bare1", "--holder", "w1"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--plan-file"));

    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");
    assert_eq!(git.list_refs(&["refs/symphony/claims/"]).unwrap().len(), 0);
}

#[test]
fn claim_next_enforces_holds_subtree_meters_and_dispatch_holds_and_releases_on_merge_park_reclaim()
{
    // Oracle: test/test_resource_admission.sh test_issue3_live_taskalisk_planner_...
    let tmp = TempDir::new("resources");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    let mut caps = BTreeMap::new();
    caps.insert(String::from("gpu"), 2);
    seed_concert(
        &repo,
        &wt,
        "res1",
        RESOURCE_DAG,
        Some(RESOURCE_PLAN),
        caps,
        None,
    );

    let (c1, wt1, _) = claim_json(&repo, "res1", "w1");
    assert_eq!(
        c1.get("issue").and_then(JsonValue::as_str),
        Some("example/res#1")
    );
    let (c4, _, _) = claim_json(&repo, "res1", "w2");
    assert_eq!(
        c4.get("issue").and_then(JsonValue::as_str),
        Some("example/res#4")
    );
    let (c6, _, _) = claim_json(&repo, "res1", "w3");
    assert_eq!(
        c6.get("issue").and_then(JsonValue::as_str),
        Some("example/res#6")
    );

    let withheld_out = run_cli(
        &repo,
        &["claim-next", "--concert", "res1", "--holder", "w4"],
    );
    assert_eq!(withheld_out.status.code(), Some(1));
    let err_txt = String::from_utf8_lossy(&withheld_out.stderr);
    assert!(err_txt.contains("holds conflict"));
    assert!(err_txt.contains("meter gpu capacity exceeded"));
    assert!(err_txt.contains("status_blocked"));

    // Boarding #1 releases device/gpu -> #2 becomes claimable.
    commit_file_in_wt(&wt1, "gpu1.txt", "done", "finish #1");
    let m1 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "res1",
            "--issue",
            "example/res#1",
            "--json",
        ],
    ));
    assert!(unlocked_ids(&m1).contains(&String::from("example/res#2")));
    assert_eq!(
        claim_json(&repo, "res1", "w4")
            .0
            .get("issue")
            .and_then(JsonValue::as_str),
        Some("example/res#2")
    );

    // Parking #4 releases docs/ -> #5 becomes claimable.
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "park",
            "--concert",
            "res1",
            "--issue",
            "example/res#4",
            "--kind",
            "blocked",
            "--reason",
            "wait",
            "--json",
        ],
    ));
    assert_eq!(
        claim_json(&repo, "res1", "w5")
            .0
            .get("issue")
            .and_then(JsonValue::as_str),
        Some("example/res#5")
    );

    // Reclaiming #6 releases gpu*2 -> boarding #6 lets #7 claim.
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "reclaim",
            "--concert",
            "res1",
            "--issue",
            "example/res#6",
            "--json",
        ],
    ));
    let (c6_again, wt6, _) = claim_json(&repo, "res1", "w6");
    assert_eq!(
        c6_again.get("issue").and_then(JsonValue::as_str),
        Some("example/res#6")
    );
    commit_file_in_wt(&wt6, "m6.txt", "done", "finish #6");
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "res1",
            "--issue",
            "example/res#6",
            "--json",
        ],
    ));
    assert_eq!(
        claim_json(&repo, "res1", "w7")
            .0
            .get("issue")
            .and_then(JsonValue::as_str),
        Some("example/res#7")
    );
}

#[test]
fn claim_next_and_merge_to_train_respect_legacy_numeric_claim_and_isolate_qualified_repos() {
    // Oracle: test/test_repo_scope_and_claims.sh test_issue2_same_number_across_concerts_and_legacy_numeric_claim_upgrade.
    let tmp = TempDir::new("legacy-claim");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt,
        "c-one",
        REPO_ONE_DAG,
        Some(REPO_ONE_PLAN),
        BTreeMap::new(),
        None,
    );
    seed_concert(
        &repo,
        &wt,
        "c-two",
        REPO_TWO_DAG,
        Some(REPO_TWO_PLAN),
        BTreeMap::new(),
        None,
    );

    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");
    let legacy_br = "symphony/c-one/issue-42";
    let legacy_wt = wt.join("c-one").join("issue-42");
    git.worktree_add(
        &legacy_wt,
        &WorktreeAddSpec::NewBranch {
            branch: String::from(legacy_br),
            start_point: String::from("train/c-one/a"),
        },
    )
    .unwrap();
    commit_file_in_wt(&legacy_wt, "legacy.txt", "legacy", "legacy #42");
    let legacy_json = format!(
        r#"{{"schema_version":1,"issue":"x/one#42","issue_num":42,"title":"One #42","concert_id":"c-one","holder":"legacy","branch":"{legacy_br}","worktree":"{}","claimed_at":"2026-12-28T00:00:00Z","base_train":"train/c-one/a"}}"#,
        legacy_wt.to_string_lossy()
    );
    git.ref_try_create_json_cas("refs/symphony/claims/42", &legacy_json, "legacy 42")
        .unwrap();

    assert_eq!(
        run_cli(
            &repo,
            &["claim-next", "--concert", "c-one", "--holder", "w-new"]
        )
        .status
        .code(),
        Some(1)
    );

    let (c2, _, _) = claim_json(&repo, "c-two", "w-two");
    assert_eq!(
        c2.get("issue").and_then(JsonValue::as_str),
        Some("x/two#42")
    );
    assert_eq!(
        c2.get("claim_ref").and_then(JsonValue::as_str),
        Some("refs/symphony/claims/q/x/two/42")
    );

    let amb = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "c-one",
            "--issue",
            "42",
            "--branch",
            legacy_br,
        ],
    );
    assert_eq!(amb.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&amb.stderr).contains("ambiguous numeric issue selector"));

    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "c-one",
            "--issue",
            "x/one#42",
            "--branch",
            legacy_br,
            "--json",
        ],
    ));
    assert!(!git.ref_exists("refs/symphony/claims/42").unwrap());
    assert!(git.ref_exists("refs/symphony/claims/q/x/two/42").unwrap());
}

#[test]
fn two_concerts_claim_next_concurrently_without_double_claiming() {
    // Oracle: test/test_multi_concert.sh test_two_concurrent_concerts_never_double_claim_and_trains_never_collide.
    let tmp = TempDir::new("multi-concert");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt,
        "concert-1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );
    seed_concert(
        &repo,
        &wt,
        "concert-2",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );

    let r1 = repo.clone();
    let r2 = repo.clone();
    let h1 = thread::spawn(move || {
        run_cli(
            &r1,
            &[
                "claim-next",
                "--concert",
                "concert-1",
                "--holder",
                "w1",
                "--json",
            ],
        )
    });
    let h2 = thread::spawn(move || {
        run_cli(
            &r2,
            &[
                "claim-next",
                "--concert",
                "concert-2",
                "--holder",
                "w2",
                "--json",
            ],
        )
    });

    let o1 = parse_stdout_json(&h1.join().unwrap());
    let o2 = parse_stdout_json(&h2.join().unwrap());
    let mut issues = vec![
        o1.get("issue")
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned(),
        o2.get("issue")
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned(),
    ];
    issues.sort();
    assert_eq!(issues, vec!["example/demo#1", "example/demo#3"]);
}

#[test]
fn parallel_claim_next_with_meter_capacity_one_admits_exactly_one_worker() {
    // Oracle: issue #22 Test plan (Fuzz and stress) — shared frontier with .meters capacity 1 admits exactly one worker.
    let tmp = TempDir::new("meter-race");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    setup_repo(&repo);

    let dag = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "8888888888888888888888888888888888888888888888888888888888888888",
  "source": { "repository": "example/meter", "roots": [] },
  "nodes": [
    { "id": "example/meter#1", "title": "M1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/meter#2", "title": "M2", "state": "open", "status": "open", "wave": 0, "rank": 2 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/meter#1", "example/meter#2"],
  "critical_path": ["example/meter#1"]
}"#;
    let plan = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"ok":true,"error_codes":[],"artifact_hash":"8888888888888888888888888888888888888888888888888888888888888888"}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/meter#1","status":"open","holds":[],"meters":[{"name":"gpu","slots":1}]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"id":"example/meter#2","status":"open","holds":[],"meters":[{"name":"gpu","slots":1}]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":["gpu"]}"#,
        "\n"
    );

    let mut caps = BTreeMap::new();
    caps.insert(String::from("gpu"), 1);
    seed_concert(&repo, &wt, "mr1", dag, Some(plan), caps, None);

    let r1 = repo.clone();
    let r2 = repo.clone();
    let r3 = repo.clone();
    let h1 = thread::spawn(move || {
        run_cli(
            &r1,
            &["claim-next", "--concert", "mr1", "--holder", "w1", "--json"],
        )
    });
    let h2 = thread::spawn(move || {
        run_cli(
            &r2,
            &["claim-next", "--concert", "mr1", "--holder", "w2", "--json"],
        )
    });
    let h3 = thread::spawn(move || {
        run_cli(
            &r3,
            &["claim-next", "--concert", "mr1", "--holder", "w3", "--json"],
        )
    });

    let outputs = [h1.join().unwrap(), h2.join().unwrap(), h3.join().unwrap()];
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.status.code() == Some(0))
            .count(),
        1
    );
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.status.code() == Some(1))
            .count(),
        2
    );

    let git = GitAdapter::discover(&repo, fixed_clock()).expect("git");
    assert_eq!(git.list_refs(&["refs/symphony/claims/"]).unwrap().len(), 1);
}

fn setup_remote_pair(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let bare = root.join("origin.git");
    let clone_a = root.join("clone-a");
    let clone_b = root.join("clone-b");
    fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    setup_repo(&clone_a);
    run_git(
        &clone_a,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    run_git(&clone_a, &["push", "-q", "-u", "origin", "main"]);
    assert!(
        Command::new("git")
            .args(["clone", "-q"])
            .arg(&bare)
            .arg(&clone_b)
            .status()
            .unwrap()
            .success()
    );
    run_git(&clone_b, &["config", "user.name", "Symphony B"]);
    run_git(&clone_b, &["config", "user.email", "b@example.invalid"]);
    (bare, clone_a, clone_b)
}

#[test]
fn remote_cas_failure_deletes_tentative_local_claim_and_mirror_pruning_unlocks_peer() {
    // Oracle: test/test_multi_concert.sh test_remote_concurrent_resource_admission_and_mirror_pruning.
    let tmp = TempDir::new("remote-cas");
    let (bare, clone_a, clone_b) = setup_remote_pair(tmp.path());
    seed_concert(
        &clone_a,
        &tmp.path().join("wt-a"),
        "rgpu1",
        GPU_DAG_A,
        Some(GPU_PLAN),
        BTreeMap::new(),
        Some("origin"),
    );
    seed_concert(
        &clone_b,
        &tmp.path().join("wt-b"),
        "rgpu2",
        GPU_DAG_B,
        Some(GPU_PLAN),
        BTreeMap::new(),
        Some("origin"),
    );

    let first_dir = clone_a.clone();
    let second_dir = clone_b.clone();
    let ha = thread::spawn(move || {
        run_cli(
            &first_dir,
            &[
                "claim-next",
                "--concert",
                "rgpu1",
                "--holder",
                "ca",
                "--remote",
                "origin",
                "--json",
            ],
        )
    });
    let hb = thread::spawn(move || {
        run_cli(
            &second_dir,
            &[
                "claim-next",
                "--concert",
                "rgpu2",
                "--holder",
                "cb",
                "--remote",
                "origin",
                "--json",
            ],
        )
    });

    let out_a = ha.join().unwrap();
    let out_b = hb.join().unwrap();
    let a_ok = out_a.status.code() == Some(0);
    let b_ok = out_b.status.code() == Some(0);
    assert_ne!(
        a_ok, b_ok,
        "exactly one clone must win exclusive remote device/gpu hold"
    );

    let bare_git = GitAdapter::discover(&bare, fixed_clock()).unwrap();
    assert_eq!(
        bare_git
            .list_refs(&["refs/symphony/claims/"])
            .unwrap()
            .len(),
        1
    );

    let (win_dir, lose_dir, win_concert, win_json) = if a_ok {
        (&clone_a, &clone_b, "rgpu1", parse_stdout_json(&out_a))
    } else {
        (&clone_b, &clone_a, "rgpu2", parse_stdout_json(&out_b))
    };
    let lose_git = GitAdapter::discover(lose_dir, fixed_clock()).unwrap();
    assert_eq!(
        lose_git
            .list_refs(&["refs/symphony/claims/"])
            .unwrap()
            .len(),
        0
    );

    let win_issue = win_json.get("issue").and_then(JsonValue::as_str).unwrap();
    let win_wt = PathBuf::from(
        win_json
            .get("worktree")
            .and_then(JsonValue::as_str)
            .unwrap(),
    );
    let win_br = win_json.get("branch").and_then(JsonValue::as_str).unwrap();
    let peer_issue = if win_issue == "example/gpu#1" {
        "example/gpu#2"
    } else {
        "example/gpu#1"
    };

    commit_file_in_wt(&win_wt, "gpu.txt", "done", "finish gpu task");
    let win_git = GitAdapter::discover(win_dir, fixed_clock()).unwrap();
    win_git.remote_fetch_claims("origin").unwrap();

    let merge_out = parse_stdout_json(&run_cli(
        win_dir,
        &[
            "merge-to-train",
            "--concert",
            win_concert,
            "--issue",
            win_issue,
            "--branch",
            win_br,
            "--remote",
            "origin",
            "--json",
        ],
    ));
    assert_eq!(
        merge_out.get("withheld_count").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert_eq!(unlocked_ids(&merge_out), vec![peer_issue]);
    assert_eq!(
        bare_git
            .list_refs(&["refs/symphony/claims/"])
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn worker_subcommand_help_and_usage_errors_return_exact_exit_codes() {
    // Oracle: bin/git-symphony and lib/symphony/worker.sh usage/exit code contract (0, 2).
    let tmp = TempDir::new("usage");
    let repo = tmp.path().join("repo");
    setup_repo(&repo);

    for sub in [
        "claim-next",
        "merge-to-train",
        "park",
        "unpark",
        "reclaim",
        "unclaim",
    ] {
        let help = run_cli(&repo, &[sub, "--help"]);
        assert_eq!(help.status.code(), Some(0), "{sub} --help must exit 0");
        assert!(String::from_utf8_lossy(&help.stdout).contains("usage: git symphony"));
    }

    assert_eq!(run_cli(&repo, &["claim-next"]).status.code(), Some(2));
    assert_eq!(
        run_cli(
            &repo,
            &[
                "park",
                "--concert",
                "c1",
                "--issue",
                "1",
                "--kind",
                "bogus",
                "--reason",
                "x"
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_cli(
            &repo,
            &[
                "merge-to-train",
                "--concert",
                "c1",
                "--issue",
                "1",
                "--train-max",
                "0"
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_cli(
            &repo,
            &[
                "park",
                "--concert",
                "c1",
                "--issue",
                "1",
                "--kind",
                "failed",
                "--reason",
                "x",
                "--evidence",
                "/nonexistent/evidence.txt"
            ],
        )
        .status
        .code(),
        Some(2)
    );
}

#[test]
fn merge_park_and_reclaim_preserve_completed_result_when_remote_unavailable() {
    // Oracle: PR #29 review (worker.rs:874) — remote cleanup failure after local completion must
    // warn on stderr and preserve exit 0, JSON output, and task worktree tidying.
    let tmp = TempDir::new("remote-down");
    let (bare, clone_a, _clone_b) = setup_remote_pair(tmp.path());
    seed_concert(
        &clone_a,
        &tmp.path().join("wt-a"),
        "rdown",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        Some("origin"),
    );
    seed_concert(
        &clone_a,
        &tmp.path().join("wt-a2"),
        "rdown2",
        REPO_ONE_DAG,
        Some(REPO_ONE_PLAN),
        BTreeMap::new(),
        Some("origin"),
    );

    // 1. Claim #1 (for merge-to-train), #3 (for park), and x/one#42 (for reclaim) while remote is reachable.
    let claim1 = parse_stdout_json(&run_cli(
        &clone_a,
        &[
            "claim-next",
            "--concert",
            "rdown",
            "--holder",
            "w1",
            "--remote",
            "origin",
            "--json",
        ],
    ));
    let wt1 = PathBuf::from(claim1.get("worktree").and_then(JsonValue::as_str).unwrap());
    let br1 = claim1.get("branch").and_then(JsonValue::as_str).unwrap();
    commit_file_in_wt(&wt1, "f1.txt", "done", "finish #1");

    let _claim3 = parse_stdout_json(&run_cli(
        &clone_a,
        &[
            "claim-next",
            "--concert",
            "rdown",
            "--holder",
            "w2",
            "--remote",
            "origin",
            "--json",
        ],
    ));
    let _claim_reclaim = parse_stdout_json(&run_cli(
        &clone_a,
        &[
            "claim-next",
            "--concert",
            "rdown2",
            "--holder",
            "w3",
            "--remote",
            "origin",
            "--json",
        ],
    ));

    // Break the remote by removing the bare repository directory.
    fs::remove_dir_all(&bare).expect("remove bare remote");

    // 2. merge-to-train must succeed (exit 0), emit JSON, tidy task worktree, and warn on stderr.
    let merge_out = run_cli(
        &clone_a,
        &[
            "merge-to-train",
            "--concert",
            "rdown",
            "--issue",
            "example/demo#1",
            "--branch",
            br1,
            "--remote",
            "origin",
            "--json",
        ],
    );
    assert_eq!(
        merge_out.status.code(),
        Some(0),
        "merge-to-train must preserve exit 0 when remote cleanup fails; stderr={}",
        String::from_utf8_lossy(&merge_out.stderr)
    );
    let merge_json = parse_stdout_json(&merge_out);
    assert_eq!(
        merge_json.get("event").and_then(JsonValue::as_str),
        Some("merge-to-train")
    );
    assert!(
        String::from_utf8_lossy(&merge_out.stderr).contains("warning:"),
        "expected remote cleanup warning on stderr"
    );
    assert!(!wt1.exists(), "clean task worktree must still be tidied");

    // 3. park #3 while remote is broken must also preserve exit 0, JSON output, and warn on stderr.
    let park_out = run_cli(
        &clone_a,
        &[
            "park",
            "--concert",
            "rdown",
            "--issue",
            "example/demo#3",
            "--kind",
            "blocked",
            "--reason",
            "waiting on upstream",
            "--remote",
            "origin",
            "--json",
        ],
    );
    assert_eq!(
        park_out.status.code(),
        Some(0),
        "park must preserve exit 0 when remote cleanup fails; stderr={}",
        String::from_utf8_lossy(&park_out.stderr)
    );
    let park_json = parse_stdout_json(&park_out);
    assert_eq!(
        park_json.get("event").and_then(JsonValue::as_str),
        Some("park")
    );
    assert!(
        String::from_utf8_lossy(&park_out.stderr).contains("warning:"),
        "expected remote cleanup warning on stderr for park"
    );

    // 4. reclaim x/one#42 while remote is broken must preserve exit 0, JSON output, and warn on stderr.
    let reclaim_out = run_cli(
        &clone_a,
        &[
            "reclaim",
            "--concert",
            "rdown2",
            "--issue",
            "x/one#42",
            "--reason",
            "worker died",
            "--remote",
            "origin",
            "--json",
        ],
    );
    assert_eq!(
        reclaim_out.status.code(),
        Some(0),
        "reclaim must preserve exit 0 when remote cleanup fails; stderr={}",
        String::from_utf8_lossy(&reclaim_out.stderr)
    );
    let reclaim_json = parse_stdout_json(&reclaim_out);
    assert_eq!(
        reclaim_json.get("event").and_then(JsonValue::as_str),
        Some("reclaim")
    );
    assert!(
        String::from_utf8_lossy(&reclaim_out.stderr).contains("warning:"),
        "expected remote cleanup warning on stderr for reclaim"
    );
}

#[test]
fn merge_to_train_preserves_pending_intent_on_post_merge_head_read_error_for_retry_recovery() {
    // Oracle: PR #29 review (worker.rs:1663) — when git merge succeeds but post-merge rev-parse
    // HEAD fails, pending-merge intent must remain so retry recovers the landed merge.
    let tmp = TempDir::new("head-read-err");
    let repo = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    setup_repo(&repo);
    seed_concert(
        &repo,
        &wt_root,
        "rec1",
        STANDARD_DAG,
        Some(STANDARD_PLAN),
        BTreeMap::new(),
        None,
    );

    let claim = parse_stdout_json(&run_cli(
        &repo,
        &[
            "claim-next",
            "--concert",
            "rec1",
            "--holder",
            "w1",
            "--json",
        ],
    ));
    let task_wt = PathBuf::from(claim.get("worktree").and_then(JsonValue::as_str).unwrap());
    let branch = claim.get("branch").and_then(JsonValue::as_str).unwrap();
    commit_file_in_wt(&task_wt, "feat.txt", "work", "implement #1");

    // Locate the real git binary and build a one-shot shim that fails the first
    // `rev-parse --verify HEAD` right after `merge --no-ff`.
    let real_git = String::from_utf8_lossy(
        &Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .expect("find git")
            .stdout,
    )
    .trim()
    .to_owned();
    let shim_dir = tmp.path().join("shim-bin");
    fs::create_dir_all(&shim_dir).expect("mkdir shim");
    let merge_seen = tmp.path().join("merge-seen");
    let fail_once = tmp.path().join("fail-once");
    fs::write(&fail_once, "armed\n").expect("arm fault");

    let shim_git = shim_dir.join("git");
    let script = format!(
        "#!/bin/sh\n\
         real_git='{real_git}'\n\
         merge_seen='{merge_seen}'\n\
         fail_once='{fail_once}'\n\
         case \" $* \" in\n\
           *\" merge --no-ff \"*)\n\
             \"$real_git\" \"$@\"\n\
             rc=$?\n\
             if [ \"$rc\" -eq 0 ]; then : > \"$merge_seen\"; fi\n\
             exit \"$rc\"\n\
             ;;\n\
           *\" rev-parse --verify HEAD \"*)\n\
             if [ -f \"$merge_seen\" ] && [ -f \"$fail_once\" ]; then\n\
               rm -f \"$fail_once\"\n\
               printf 'injected post-merge HEAD read failure\\n' >&2\n\
               exit 1\n\
             fi\n\
             ;;\n\
         esac\n\
         exec \"$real_git\" \"$@\"\n",
        real_git = real_git,
        merge_seen = merge_seen.display(),
        fail_once = fail_once.display(),
    );
    fs::write(&shim_git, script).expect("write shim git");
    let mut perms = fs::metadata(&shim_git).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&shim_git, perms).expect("chmod +x shim");

    let base_path = std::env::var("PATH").unwrap_or_default();
    let shim_path = format!("{}:{base_path}", shim_dir.display());

    // First attempt: git merge lands, then injected HEAD read fails -> non-zero exit.
    let first = run_cli_with_env(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "rec1",
            "--issue",
            "example/demo#1",
            "--branch",
            branch,
            "--json",
        ],
        &[("PATH", &shim_path)],
    );
    assert_ne!(
        first.status.code(),
        Some(0),
        "first merge-to-train must fail due to injected HEAD read failure"
    );

    // Pending merge intent MUST still exist!
    let git = GitAdapter::discover(&repo, fixed_clock()).unwrap();
    let pending_refs = git
        .list_refs(&["refs/symphony/concerts/rec1/pending-merges/"])
        .unwrap();
    assert_eq!(
        pending_refs.len(),
        1,
        "pending merge intent must be preserved when merge completion is uncertain"
    );

    // Retry without fault: must recover the landed merge and complete boarding!
    let retry = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "rec1",
            "--issue",
            "example/demo#1",
            "--branch",
            branch,
            "--json",
        ],
    );
    assert_eq!(
        retry.status.code(),
        Some(0),
        "retry merge-to-train must recover landed merge; stderr={}",
        String::from_utf8_lossy(&retry.stderr)
    );
    let retry_json = parse_stdout_json(&retry);
    assert_eq!(
        retry_json.get("event").and_then(JsonValue::as_str),
        Some("merge-to-train")
    );
    assert!(
        git.list_refs(&["refs/symphony/concerts/rec1/pending-merges/"])
            .unwrap()
            .is_empty(),
        "pending merge intent must be cleaned after recovery"
    );
    let state = ConcertState::from_json_str(
        &git.ref_read_json("refs/symphony/concerts/rec1/state")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(state.merged_tasks.contains(&"example/demo#1".to_owned()));
}
