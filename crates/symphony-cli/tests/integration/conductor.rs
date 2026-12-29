//! Black-box CLI integration tests for conductor and dispatcher subcommands:
//! `flip-train`, `mark-landed`, `eject`, `reconcile`, `discoveries`, `discovery-add`,
//! and `discovery-resolve` (`discovery-ack`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_cli::adapters::{ClockAdapter, GitAdapter, WorktreeAddSpec};
use symphony_core::json::{JsonValue, parse_json};
use symphony_core::metadata::SCHEMA_VERSION;
use symphony_core::model::{
    AdmissionNode, ClaimPayload, ConcertId, ConcertState, DagAdmission, DagContainer,
    DiscoveriesContainer, RepoSlug, ReviewPolicy, TaskaliskDag, TrainInfo, TrainIssueRecord,
    TrainSlug,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW: &str = "2026-12-29T12:00:00Z";
const FIXED_NOW_2: &str = "2026-12-29T12:05:00Z";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-conductor-{label}-{pid}-{id}"));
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
        .env("SYMPHONY_HOLDER", "conductor-test")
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

fn init_git_repo(dir: &Path, object_format: Option<&str>) {
    fs::create_dir_all(dir).expect("mkdir repo");
    let mut init = Command::new("git");
    init.args(["init", "-q", "-b", "main"]);
    if let Some(fmt) = object_format {
        init.arg(format!("--object-format={fmt}"));
    }
    assert!(init.arg(dir).status().expect("git init").success());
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

fn commit_file(wt: &Path, file: &str, contents: &str, msg: &str) -> String {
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
    rev_parse(wt, "HEAD")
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

fn fixed_clock() -> ClockAdapter {
    ClockAdapter::from_override(FIXED_NOW).expect("clock")
}

fn build_demo_dag(repo_slug: &str, nodes: &[(&str, &str, u64)], edges: &[(&str, &str)]) -> String {
    let mut node_objs = Vec::new();
    let mut adm_nodes = BTreeMap::new();
    for (id, title, wave) in nodes {
        node_objs.push(format!(
            r#"{{"id":"{id}","title":"{title}","url":null,"state":"open","status":"open","wave":{wave},"rank":null,"milestone":null,"opaque":false,"untrusted":false}}"#
        ));
        adm_nodes.insert(
            id.to_ascii_lowercase(),
            AdmissionNode {
                id: (*id).to_owned(),
                status: String::from("open"),
                holds: Vec::new(),
                meters: Vec::new(),
                dispatch_holds: Vec::new(),
            },
        );
    }
    let edge_objs: Vec<String> = edges
        .iter()
        .map(|(f, t)| format!(r#"{{"from":"{f}","to":"{t}"}}"#))
        .collect();
    let raw = format!(
        r#"{{
          "_schema": {{"id": "taskalisk.dag", "version": "1.0.0"}},
          "artifact_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          "source": {{"repository": "{repo_slug}", "roots": []}},
          "nodes": [{}],
          "edges": {{"declared": [{}], "reduced": [{}], "redundant": [], "completed": []}},
          "waves": [],
          "frontier": [],
          "critical_path": []
        }}"#,
        node_objs.join(","),
        edge_objs.join(","),
        edge_objs.join(",")
    );
    let dag = TaskaliskDag::from_json_str(&raw).expect("valid dag json");
    let container = DagContainer {
        schema_version: SCHEMA_VERSION,
        concert_id: String::from("seed"),
        roadmap: None,
        execution_repo: Some(repo_slug.to_owned()),
        captured_at: FIXED_NOW.to_owned(),
        source: String::from("dag-file+plan"),
        dag_sha256: "0".repeat(64),
        receipt: None,
        admission: Some(DagAdmission {
            complete: true,
            source: String::from("taskalisk-plan"),
            artifact_hash: Some(String::from("a").repeat(64)),
            reason: None,
            unadmitted_override: None,
            sem_capacities: BTreeMap::new(),
            unknown_semaphores: Vec::new(),
            nodes: adm_nodes,
        }),
        dag,
    };
    container.to_json().to_pretty_string()
}

struct SeededConcert {
    repo: PathBuf,
    wt_root: PathBuf,
    train_wt: PathBuf,
    concert_id: ConcertId,
    git: GitAdapter,
}

impl SeededConcert {
    fn create(
        tmp: &TempDir,
        cid: &str,
        repo_slug: &str,
        initial_slug: &str,
        nodes: &[(&str, &str, u64)],
        edges: &[(&str, &str)],
        object_format: Option<&str>,
    ) -> Self {
        let repo = tmp.path().join("repo");
        let wt_root = tmp.path().join("wt");
        init_git_repo(&repo, object_format);
        let git = GitAdapter::discover(&repo, fixed_clock()).expect("discover git");

        let concert_id = ConcertId::parse(cid).expect("cid");
        let slug = TrainSlug::parse(initial_slug).expect("slug");
        let train_branch = slug.branch_name(&concert_id);
        let train_wt_str = slug.worktree_path(&wt_root.to_string_lossy(), &concert_id);
        let train_wt = PathBuf::from(&train_wt_str);
        fs::create_dir_all(train_wt.parent().expect("wt parent")).expect("mkdir concert wt");

        git.worktree_add(
            &train_wt,
            &WorktreeAddSpec::NewBranch {
                branch: train_branch.clone(),
                start_point: String::from("main"),
            },
        )
        .expect("create train worktree");

        let mut train_issues = BTreeMap::new();
        train_issues.insert(slug.as_str().to_owned(), Vec::new());

        let state = ConcertState {
            schema_version: SCHEMA_VERSION,
            concert_id: concert_id.clone(),
            roadmap: None,
            execution_repo: Some(RepoSlug::parse(repo_slug).expect("repo slug")),
            sem_capacities: BTreeMap::new(),
            worktrees_dir: wt_root.to_string_lossy().into_owned(),
            remote: None,
            base_branch: String::from("main"),
            verify_cmd: None,
            epoch: 1,
            created_at: FIXED_NOW.to_owned(),
            updated_at: FIXED_NOW.to_owned(),
            active_train: TrainInfo {
                slug,
                branch: train_branch,
                worktree: train_wt_str,
                base_ref: String::from("main"),
                adopted: false,
                created_at: FIXED_NOW.to_owned(),
                flipped_at: None,
                landed_at: None,
            },
            in_flight_trains: Vec::new(),
            landed_trains: Vec::new(),
            merged_tasks: Vec::new(),
            parked_tasks: BTreeMap::new(),
            ejection_holds: BTreeMap::new(),
            reconciled_tasks: Vec::new(),
            train_issues,
            train_reviews: BTreeMap::new(),
            ejected_tasks: Vec::new(),
            train_limits: None,
            review_policy: Some(ReviewPolicy::disabled()),
        };

        let dag_json = build_demo_dag(repo_slug, nodes, edges);
        let disc = DiscoveriesContainer::new(concert_id.clone());

        git.ref_try_create_json_cas(&concert_id.dag_ref(), &dag_json, "seed dag")
            .expect("write dag");
        git.ref_try_create_json_cas(
            &concert_id.discoveries_ref(),
            &disc.to_json().to_pretty_string(),
            "seed disc",
        )
        .expect("write disc");
        git.ref_try_create_json_cas(&concert_id.state_ref(), &state.to_json_pretty(), "seed st")
            .expect("write state");

        Self {
            repo,
            wt_root,
            train_wt,
            concert_id,
            git,
        }
    }

    fn read_state(&self) -> ConcertState {
        let raw = self
            .git
            .ref_read_json_required(&self.concert_id.state_ref())
            .expect("read state");
        ConcertState::from_json_str(&raw).expect("parse state")
    }

    fn write_state(&self, state: &ConcertState) {
        let oid = self
            .git
            .ref_oid(&self.concert_id.state_ref())
            .expect("state oid");
        self.git
            .ref_write_json_cas(
                &self.concert_id.state_ref(),
                &state.to_json_pretty(),
                oid.as_deref(),
                "update seeded state",
            )
            .expect("write state");
    }

    /// Creates a task branch off the active train, commits `file`, merges `--no-ff` onto
    /// the active train, and updates `state.merged_tasks` + `state.train_issues`.
    fn board_task(&self, issue: &str, issue_num: u64, file: &str, content: &str) -> String {
        let state = self.read_state();
        let slug = state.active_train.slug.as_str().to_owned();
        let train_wt = PathBuf::from(&state.active_train.worktree);
        let branch = format!("symphony/{}/issue-{issue_num}", self.concert_id.as_str());
        let task_wt = self
            .wt_root
            .join(self.concert_id.as_str())
            .join(format!("task-{issue_num}"));

        self.git
            .worktree_add(
                &task_wt,
                &WorktreeAddSpec::NewBranch {
                    branch: branch.clone(),
                    start_point: state.active_train.branch.clone(),
                },
            )
            .expect("create task wt");
        commit_file(&task_wt, file, content, &format!("implement {issue}"));

        let merge_sha = self
            .git
            .merge_no_ff(&train_wt, &branch, &format!("board {issue}"))
            .expect("merge task onto train");

        let mut next = state;
        next.merged_tasks.push(issue.to_owned());
        next.train_issues
            .entry(slug)
            .or_default()
            .push(TrainIssueRecord {
                issue: issue.to_owned(),
                issue_num,
                branch: Some(branch),
                merge_sha: Some(merge_sha.clone()),
                adopted: None,
                merged_at: FIXED_NOW.to_owned(),
            });
        self.write_state(&next);
        merge_sha
    }

    fn merge_into_main(&self, branch: &str) {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&self.repo)
                .args(["merge", "--no-ff", "-m", &format!("land {branch}"), branch])
                .status()
                .expect("git merge into main")
                .success()
        );
    }

    fn seed_claim(&self, concert_id: &str, issue: &str, issue_num: u64, holder: &str) {
        let parsed = symphony_core::model::IssueId::parse(issue).expect("qualified issue");
        let claim_ref = parsed.claim_ref();
        let payload = ClaimPayload {
            schema_version: 2,
            issue: issue.to_owned(),
            issue_num,
            title: format!("Issue {issue_num}"),
            concert_id: concert_id.to_owned(),
            holder: holder.to_owned(),
            claim_ref: Some(claim_ref.clone()),
            branch: format!("symphony/{concert_id}/issue-{issue_num}"),
            worktree: self
                .wt_root
                .join(format!("claimed-{issue_num}"))
                .to_string_lossy()
                .into_owned(),
            holds: Vec::new(),
            meters: Vec::new(),
            claimed_at: FIXED_NOW.to_owned(),
            base_train: self.read_state().active_train.branch,
        };
        self.git
            .ref_try_create_json_cas(&claim_ref, &payload.to_json().to_pretty_string(), "claim")
            .expect("write claim");
    }
}

fn json_str_field<'a>(val: &'a JsonValue, key: &str) -> Option<&'a str> {
    val.get(key).and_then(JsonValue::as_str)
}

fn json_nested_str<'a>(val: &'a JsonValue, outer: &str, inner: &str) -> Option<&'a str> {
    val.get(outer)
        .and_then(|v| v.get(inner))
        .and_then(JsonValue::as_str)
}

fn json_str_vec(val: &JsonValue, key: &str) -> Vec<String> {
    val.get(key)
        .and_then(JsonValue::as_array)
        .expect("array")
        .iter()
        .map(|v| v.as_str().expect("str").to_owned())
        .collect()
}

#[test]
fn flip_train_stacks_off_active_train_and_emits_expected_json() {
    // Oracle: conductor.sh locked_flip_train stacks b off a and populates JSON fields.
    let tmp = TempDir::new("flip-train");
    let seeded = SeededConcert::create(
        &tmp,
        "flip1",
        "example/demo",
        "a",
        &[("example/demo#1", "Task 1", 0)],
        &[],
        None,
    );
    seeded.board_task("example/demo#1", 1, "a.txt", "from train a\n");

    let out_b = run_cli(
        &seeded.repo,
        &["flip-train", "--concert", "flip1", "--json"],
    );
    assert_eq!(
        out_b.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&out_b)
    );
    let json_b = parse_stdout_json(&out_b);
    assert_eq!(json_str_field(&json_b, "event"), Some("flip-train"));
    assert_eq!(json_str_field(&json_b, "concert_id"), Some("flip1"));
    assert_eq!(json_b.get("epoch").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(json_nested_str(&json_b, "in_flight", "slug"), Some("a"));
    assert_eq!(
        json_nested_str(&json_b, "in_flight", "branch"),
        Some("train/flip1/a")
    );
    assert_eq!(json_nested_str(&json_b, "active_train", "slug"), Some("b"));
    assert_eq!(
        json_nested_str(&json_b, "active_train", "branch"),
        Some("train/flip1/b")
    );
    assert_eq!(
        json_nested_str(&json_b, "active_train", "base_ref"),
        Some("train/flip1/a")
    );
    assert_eq!(
        json_nested_str(&json_b, "active_train", "created_at"),
        Some(FIXED_NOW)
    );
    assert!(seeded.wt_root.join("flip1/train-b/a.txt").is_file());
}

#[test]
fn flip_train_supports_explicit_next_slug_and_z_to_t27_progression() {
    // Oracle: graph.sh next_train_slug (z -> t27 -> t28) and --next <slug> human output.
    let tmp = TempDir::new("flip-prog");
    let seeded = SeededConcert::create(
        &tmp,
        "flip2",
        "example/demo",
        "b",
        &[
            ("example/demo#1", "Task 1", 0),
            ("example/demo#2", "Task 2", 0),
            ("example/demo#3", "Task 3", 0),
        ],
        &[],
        None,
    );
    // Allow 3 unlanded trains so this test exercises b -> z -> t27 -> t28 slug progression.
    let mut st_prog = seeded.read_state();
    st_prog.train_limits = Some(
        st_prog
            .effective_train_limits()
            .with_max_in_flight_trains(3)
            .expect("cap 3"),
    );
    seeded.write_state(&st_prog);
    seeded.board_task("example/demo#1", 1, "f1.txt", "task 1\n");

    let out_z = run_cli(
        &seeded.repo,
        &["flip-train", "--concert", "flip2", "--next", "z"],
    );
    assert_eq!(
        out_z.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&out_z)
    );
    let human_z = stdout_str(&out_z);
    assert!(
        human_z.contains("Flipped concert flip2 train: train/flip2/b -> train/flip2/z (epoch 2)")
    );
    assert!(human_z.contains("in_flight:    train/flip2/b"));
    assert!(human_z.contains("active_train: train/flip2/z"));

    seeded.board_task("example/demo#2", 2, "f2.txt", "task 2\n");
    let out_t27 = run_cli(
        &seeded.repo,
        &["flip-train", "--concert", "flip2", "--json"],
    );
    assert_eq!(out_t27.status.code(), Some(0));
    assert_eq!(
        json_nested_str(&parse_stdout_json(&out_t27), "active_train", "slug"),
        Some("t27")
    );

    seeded.board_task("example/demo#3", 3, "f3.txt", "task 3\n");
    let out_t28 = run_cli(
        &seeded.repo,
        &["flip-train", "--concert", "flip2", "--json"],
    );
    assert_eq!(out_t28.status.code(), Some(0));
    assert_eq!(
        json_nested_str(&parse_stdout_json(&out_t28), "active_train", "slug"),
        Some("t28")
    );
}

#[test]
fn flip_train_rejects_duplicate_slug_and_existing_branch() {
    // Oracle: conductor.sh locked_flip_train exits 1 on duplicate slug or existing git branch.
    let tmp = TempDir::new("flip-dup");
    let seeded = SeededConcert::create(
        &tmp,
        "fdup",
        "example/demo",
        "a",
        &[("example/demo#1", "Task 1", 0)],
        &[],
        None,
    );
    seeded.board_task("example/demo#1", 1, "a.txt", "task 1\n");
    let state_before = rev_parse(&seeded.repo, &seeded.concert_id.state_ref());

    // Duplicate active slug
    let dup = run_cli(
        &seeded.repo,
        &["flip-train", "--concert", "fdup", "--next", "a"],
    );
    assert_eq!(dup.status.code(), Some(1));
    assert!(stderr_str(&dup).contains("already exists"));
    assert_eq!(
        rev_parse(&seeded.repo, &seeded.concert_id.state_ref()),
        state_before
    );

    // Pre-existing branch train/fdup/b
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&seeded.repo)
            .args(["branch", "train/fdup/b", "main"])
            .status()
            .expect("git branch")
            .success()
    );
    let br_err = run_cli(&seeded.repo, &["flip-train", "--concert", "fdup"]);
    assert_eq!(br_err.status.code(), Some(1));
    assert!(stderr_str(&br_err).contains("branch already exists"));
    assert_eq!(
        rev_parse(&seeded.repo, &seeded.concert_id.state_ref()),
        state_before
    );
}

#[test]
fn mark_landed_supports_short_and_full_train_names_and_rejects_invalid_targets() {
    // Oracle: conductor.sh cmd_mark_landed normalizes <slug> and train/<id>/<slug>; rejects already-landed/unknown.
    let tmp = TempDir::new("mark-landed");
    let seeded = SeededConcert::create(
        &tmp,
        "land1",
        "example/demo",
        "a",
        &[("example/demo#1", "Task 1", 0)],
        &[],
        None,
    );
    seeded.board_task("example/demo#1", 1, "a.txt", "task 1\n");
    assert_eq!(
        run_cli(&seeded.repo, &["flip-train", "--concert", "land1"])
            .status
            .code(),
        Some(0)
    );
    seeded.merge_into_main("train/land1/a");

    // Land in-flight train 'a' using bare slug (JSON mode)
    let land_a = run_cli_with_env(
        &seeded.repo,
        &[
            "mark-landed",
            "--concert",
            "land1",
            "--train",
            "a",
            "--json",
        ],
        &[("SYMPHONY_NOW", FIXED_NOW_2)],
    );
    assert_eq!(
        land_a.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&land_a)
    );
    let json_a = parse_stdout_json(&land_a);
    assert_eq!(
        json_a.get("event").and_then(JsonValue::as_str),
        Some("mark-landed")
    );
    assert_eq!(
        json_a.get("concert_id").and_then(JsonValue::as_str),
        Some("land1")
    );
    assert_eq!(json_a.get("train").and_then(JsonValue::as_str), Some("a"));
    assert_eq!(
        json_a.get("landed_at").and_then(JsonValue::as_str),
        Some(FIXED_NOW_2)
    );
    assert_eq!(json_a.get("epoch").and_then(JsonValue::as_u64), Some(3));

    // Re-landing 'a' fails closed with exit 1
    let dup_a = run_cli(
        &seeded.repo,
        &["mark-landed", "--concert", "land1", "--train", "a"],
    );
    assert_eq!(dup_a.status.code(), Some(1));
    assert!(stderr_str(&dup_a).contains("already marked landed"));

    // Unknown train fails closed with exit 1
    let unknown = run_cli(
        &seeded.repo,
        &["mark-landed", "--concert", "land1", "--train", "zzz"],
    );
    assert_eq!(unknown.status.code(), Some(1));
    assert!(stderr_str(&unknown).contains("not found"));

    // Land active train 'b' using full train/<id>/<slug> form (human mode)
    let land_b = run_cli(
        &seeded.repo,
        &[
            "mark-landed",
            "--concert",
            "land1",
            "--train",
            "train/land1/b",
        ],
    );
    assert_eq!(
        land_b.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&land_b)
    );
    assert_eq!(
        stdout_str(&land_b),
        "Marked train b landed in concert land1 (epoch 4)\n"
    );

    let st = seeded.read_state();
    assert_eq!(st.in_flight_trains.len(), 0);
    assert_eq!(st.landed_trains.len(), 2);
    assert_eq!(st.active_train.landed_at.as_deref(), Some(FIXED_NOW));

    // Wrong concert prefix fails validation with exit 2
    let bad_prefix = run_cli(
        &seeded.repo,
        &[
            "mark-landed",
            "--concert",
            "land1",
            "--train",
            "train/other/b",
        ],
    );
    assert_eq!(bad_prefix.status.code(), Some(2));
}

#[test]
fn eject_reverts_merge_with_short_sha_records_holds_and_rejects_duplicate() {
    // Oracle: test_symphony.sh test_eject_reverts_merge_and_reports_impacted_downstream + test_issue5_eject_valid_pair_and_duplicate_retry.
    let tmp = TempDir::new("eject-golden");
    let seeded = SeededConcert::create(
        &tmp,
        "ej1",
        "example/demo",
        "a",
        &[
            ("example/demo#1", "Foundation", 0),
            ("example/demo#2", "Service", 1),
            ("example/demo#3", "Independent", 0),
            ("example/demo#4", "Integration", 2),
        ],
        &[
            ("example/demo#1", "example/demo#2"),
            ("example/demo#2", "example/demo#4"),
            ("example/demo#3", "example/demo#4"),
        ],
        None,
    );

    let sha1 = seeded.board_task("example/demo#1", 1, "one.txt", "from one\n");
    let _sha3 = seeded.board_task("example/demo#3", 3, "three.txt", "from three\n");
    let _sha2 = seeded.board_task("example/demo#2", 2, "two.txt", "from two\n");
    seeded.seed_claim("ej1", "example/demo#4", 4, "w3");

    let short_sha1: String = sha1.chars().take(12).collect();
    let ej_args = [
        "eject",
        "--concert",
        "ej1",
        "--train",
        "train/ej1/a",
        "--issue",
        "1",
        "--merge-sha",
        short_sha1.as_str(),
        "--reason",
        "broke integration",
        "--json",
    ];
    let ej_out = run_cli(&seeded.repo, &ej_args);
    assert_eq!(
        ej_out.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&ej_out)
    );
    let json = parse_stdout_json(&ej_out);
    assert_eq!(json_str_field(&json, "event"), Some("eject"));
    assert_eq!(json_str_field(&json, "train"), Some("a"));
    assert_eq!(json_str_field(&json, "train_branch"), Some("train/ej1/a"));
    assert_eq!(json_str_field(&json, "issue"), Some("example/demo#1"));
    assert_eq!(json_str_field(&json, "merge_sha"), Some(sha1.as_str()));
    assert_eq!(json_str_field(&json, "ticket_id"), Some("D-001"));
    assert_eq!(json.get("epoch").and_then(JsonValue::as_u64), Some(2));

    let rev_sha = json_str_field(&json, "revert_sha").expect("revert_sha");
    assert_eq!(rev_sha, rev_parse(&seeded.train_wt, "HEAD"));
    assert!(!seeded.train_wt.join("one.txt").exists());
    assert!(
        seeded.train_wt.join("two.txt").is_file() && seeded.train_wt.join("three.txt").is_file()
    );
    assert_eq!(
        json_str_vec(&json, "impacted_merged"),
        vec!["example/demo#2"]
    );
    assert_eq!(
        json_str_vec(&json, "impacted_claimed"),
        vec!["example/demo#4"]
    );
    assert_eq!(
        json_str_vec(&json, "impacted_foreign_claimed"),
        Vec::<String>::new()
    );
    let holds = json
        .get("ejection_holds")
        .and_then(JsonValue::as_object)
        .expect("holds");
    assert!(holds.contains_key("example/demo#2") && holds.contains_key("example/demo#4"));

    // Duplicate eject MUST fail closed before any revert or ticket creation.
    let state_oid = rev_parse(&seeded.repo, &seeded.concert_id.state_ref());
    let disc_oid = rev_parse(&seeded.repo, &seeded.concert_id.discoveries_ref());
    let dup = run_eject(&seeded.repo, "ej1", "a", "1", &sha1, "dup", false);
    assert_eq!(dup.status.code(), Some(1));
    assert!(stderr_str(&dup).contains("no current boarding record"));
    assert_eq!(rev_parse(&seeded.train_wt, "HEAD"), rev_sha);
    assert_eq!(
        rev_parse(&seeded.repo, &seeded.concert_id.state_ref()),
        state_oid
    );
    assert_eq!(
        rev_parse(&seeded.repo, &seeded.concert_id.discoveries_ref()),
        disc_oid
    );
}

fn run_eject(
    repo: &Path,
    concert: &str,
    train: &str,
    issue: &str,
    merge_sha: &str,
    reason: &str,
    json: bool,
) -> Output {
    let mut args = vec![
        "eject",
        "--concert",
        concert,
        "--train",
        train,
        "--issue",
        issue,
        "--merge-sha",
        merge_sha,
        "--reason",
        reason,
    ];
    if json {
        args.push("--json");
    }
    run_cli(repo, &args)
}

fn run_reconcile_cmd(
    repo: &Path,
    concert: &str,
    issue: &str,
    reason: Option<&str>,
    json: bool,
) -> Output {
    let mut args = vec!["reconcile", "--concert", concert, "--issue", issue];
    if let Some(r) = reason {
        args.push("--reason");
        args.push(r);
    }
    if json {
        args.push("--json");
    }
    run_cli(repo, &args)
}

#[test]
fn eject_refuses_swapped_pairs_and_non_merge_or_dirty_worktree() {
    // Oracle: test_symphony.sh issue #5 swapped pair validation + dirty worktree fail-closed check.
    let tmp = TempDir::new("eject-swap");
    let seeded = SeededConcert::create(
        &tmp,
        "ejswap",
        "example/demo",
        "a",
        &[
            ("example/demo#1", "Task 1", 0),
            ("example/demo#3", "Task 3", 0),
        ],
        &[],
        None,
    );
    let sha1 = seeded.board_task("example/demo#1", 1, "one.txt", "task 1\n");
    let sha3 = seeded.board_task("example/demo#3", 3, "three.txt", "task 3\n");
    let head_before = rev_parse(&seeded.train_wt, "HEAD");
    let state_before = rev_parse(&seeded.repo, &seeded.concert_id.state_ref());
    let disc_before = rev_parse(&seeded.repo, &seeded.concert_id.discoveries_ref());

    for (issue, wrong_sha) in [("1", sha3.as_str()), ("3", sha1.as_str())] {
        let out = run_cli(
            &seeded.repo,
            &[
                "eject",
                "--concert",
                "ejswap",
                "--train",
                "a",
                "--issue",
                issue,
                "--merge-sha",
                wrong_sha,
                "--reason",
                "swap",
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(stderr_str(&out).contains("belongs to"));
        assert_eq!(rev_parse(&seeded.train_wt, "HEAD"), head_before);
        assert_eq!(
            rev_parse(&seeded.repo, &seeded.concert_id.state_ref()),
            state_before
        );
        assert_eq!(
            rev_parse(&seeded.repo, &seeded.concert_id.discoveries_ref()),
            disc_before
        );
    }

    // Non-merge commit (parent of sha1)
    let non_merge = rev_parse(&seeded.train_wt, &format!("{sha1}^1"));
    let nm = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "ejswap",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &non_merge,
            "--reason",
            "nm",
        ],
    );
    assert_eq!(nm.status.code(), Some(1));
    assert!(stderr_str(&nm).contains("not a merge commit"));

    // Dirty train worktree fails closed before git revert
    fs::write(seeded.train_wt.join("dirty.tmp"), "uncommitted\n").expect("dirty file");
    let dirty = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "ejswap",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "dirty",
        ],
    );
    assert_eq!(dirty.status.code(), Some(1));
    assert!(stderr_str(&dirty).contains("is not clean"));
    assert_eq!(rev_parse(&seeded.train_wt, "HEAD"), head_before);
}

#[test]
fn eject_refuses_inherited_train_merge_and_adopted_entry_without_merge_sha() {
    // Oracle: test_symphony.sh test_issue5_eject_invalid_identities_inherited_stale_and_adopted.
    let tmp = TempDir::new("eject-inh");
    let seeded = SeededConcert::create(
        &tmp,
        "ejinh",
        "example/demo",
        "a",
        &[("example/demo#1", "Task 1", 0)],
        &[],
        None,
    );
    let sha1 = seeded.board_task("example/demo#1", 1, "one.txt", "task 1\n");
    let head_a = rev_parse(&seeded.train_wt, "HEAD");

    assert_eq!(
        run_cli(&seeded.repo, &["flip-train", "--concert", "ejinh"])
            .status
            .code(),
        Some(0)
    );
    let tb_wt = seeded.wt_root.join("ejinh/train-b");
    let head_b = rev_parse(&tb_wt, "HEAD");

    let inh = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "ejinh",
            "--train",
            "b",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "wrong train",
        ],
    );
    assert_eq!(inh.status.code(), Some(1));
    assert!(stderr_str(&inh).contains("found on train: a"));
    assert_eq!(rev_parse(&tb_wt, "HEAD"), head_b);

    let mut st = seeded.read_state();
    if let Some(entries) = st.train_issues.get_mut("a") {
        for e in entries.iter_mut() {
            if e.issue == "example/demo#1" {
                e.merge_sha = None;
                e.adopted = Some(true);
            }
        }
    }
    seeded.write_state(&st);
    let ad = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "ejinh",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "adopted",
        ],
    );
    assert_eq!(ad.status.code(), Some(1));
    assert!(stderr_str(&ad).contains("no recorded merge_sha"));
    assert_eq!(rev_parse(&seeded.train_wt, "HEAD"), head_a);
}

#[test]
fn eject_revert_conflict_aborts_cleanly_without_mutating_state() {
    // Oracle: conductor.sh locked_eject aborts git revert cleanly on conflict and exits 1.
    let tmp = TempDir::new("eject-conflict");
    let seeded = SeededConcert::create(
        &tmp,
        "ejconf",
        "example/demo",
        "a",
        &[
            ("example/demo#1", "Task 1", 0),
            ("example/demo#2", "Task 2", 1),
        ],
        &[("example/demo#1", "example/demo#2")],
        None,
    );

    let sha1 = seeded.board_task("example/demo#1", 1, "README.txt", "line from task 1\n");
    let _sha2 = seeded.board_task(
        "example/demo#2",
        2,
        "README.txt",
        "line overwritten by task 2\n",
    );

    let head_before = rev_parse(&seeded.train_wt, "HEAD");
    let state_before = rev_parse(&seeded.repo, &seeded.concert_id.state_ref());
    let disc_before = rev_parse(&seeded.repo, &seeded.concert_id.discoveries_ref());

    let out = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "ejconf",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "conflict test",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("aborted cleanly"));
    assert!(
        seeded
            .git
            .is_worktree_clean(&seeded.train_wt)
            .expect("clean check"),
        "train worktree must be clean after revert conflict abort"
    );
    assert_eq!(rev_parse(&seeded.train_wt, "HEAD"), head_before);
    assert_eq!(
        rev_parse(&seeded.repo, &seeded.concert_id.state_ref()),
        state_before
    );
    assert_eq!(
        rev_parse(&seeded.repo, &seeded.concert_id.discoveries_ref()),
        disc_before
    );
}

#[test]
fn eject_reports_foreign_concert_claims_without_recording_local_hold() {
    // Oracle: test_ejection_holds.sh foreign-concert claim reporting.
    let tmp = TempDir::new("eject-foreign");
    let seeded = SeededConcert::create(
        &tmp,
        "ejfor",
        "example/chain",
        "a",
        &[
            ("example/chain#1", "Task A", 0),
            ("example/chain#2", "Task B", 1),
        ],
        &[("example/chain#1", "example/chain#2")],
        None,
    );
    let sha1 = seeded.board_task("example/chain#1", 1, "a.txt", "A\n");
    seeded.seed_claim("other-concert", "example/chain#2", 2, "ext-worker");

    let out = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "ejfor",
            "--train",
            "a",
            "--issue",
            "example/chain#1",
            "--merge-sha",
            &sha1,
            "--reason",
            "bad A",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let json = parse_stdout_json(&out);
    assert_eq!(
        json.get("impacted_foreign_claimed")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(JsonValue::as_str).collect::<Vec<_>>()),
        Some(vec!["example/chain#2"])
    );
    assert_eq!(
        json.get("impacted_claimed")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(0)
    );
    assert_eq!(
        json.get("ejection_holds")
            .and_then(JsonValue::as_object)
            .map(|m| m.contains_key("example/chain#2")),
        Some(false)
    );
}

#[test]
fn diamond_dag_eject_and_reconcile_enforces_dependency_order() {
    // Oracle: issue #23 fuzz/stress test plan — multi-hop diamond DAG A -> {B,C} -> D -> E.
    let tmp = TempDir::new("diamond-reconcile");
    let seeded = SeededConcert::create(
        &tmp,
        "diam1",
        "example/diam",
        "a",
        &[
            ("example/diam#1", "A", 0),
            ("example/diam#2", "B", 1),
            ("example/diam#3", "C", 1),
            ("example/diam#4", "D", 2),
            ("example/diam#5", "E", 3),
        ],
        &[
            ("example/diam#1", "example/diam#2"),
            ("example/diam#1", "example/diam#3"),
            ("example/diam#2", "example/diam#4"),
            ("example/diam#3", "example/diam#4"),
            ("example/diam#4", "example/diam#5"),
        ],
        None,
    );

    let sha1 = seeded.board_task("example/diam#1", 1, "a.txt", "A\n");
    let _sha2 = seeded.board_task("example/diam#2", 2, "b.txt", "B\n");
    let _sha3 = seeded.board_task("example/diam#3", 3, "c.txt", "C\n");
    let _sha4 = seeded.board_task("example/diam#4", 4, "d.txt", "D\n");

    let ej = run_eject(&seeded.repo, "diam1", "a", "1", &sha1, "A regressed", true);
    assert_eq!(ej.status.code(), Some(0), "stderr: {}", stderr_str(&ej));
    assert_eq!(
        parse_stdout_json(&ej)
            .get("ejection_holds")
            .and_then(JsonValue::as_object)
            .map(BTreeMap::len),
        Some(3)
    );

    // Premature reconcile while A is parked -> refused (exit 1).
    let early = run_reconcile_cmd(&seeded.repo, "diam1", "2", None, false);
    assert_eq!(early.status.code(), Some(1));
    assert!(stderr_str(&early).contains("reconcile refused"));

    // Restore A, then verify out-of-order D fails before B & C.
    let mut restored = seeded.read_state();
    restored.parked_tasks.remove("example/diam#1");
    restored.merged_tasks.push(String::from("example/diam#1"));
    seeded.write_state(&restored);
    assert_eq!(
        run_reconcile_cmd(&seeded.repo, "diam1", "4", None, false)
            .status
            .code(),
        Some(1)
    );

    let rec_b = run_reconcile_cmd(&seeded.repo, "diam1", "2", Some("B ok"), true);
    assert_eq!(rec_b.status.code(), Some(0));
    let jb = parse_stdout_json(&rec_b);
    assert_eq!(json_str_field(&jb, "reason"), Some("B ok"));
    assert_eq!(
        jb.get("frontier_remaining").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert_eq!(
        run_reconcile_cmd(&seeded.repo, "diam1", "4", None, false)
            .status
            .code(),
        Some(1)
    );

    let rec_c = run_reconcile_cmd(&seeded.repo, "diam1", "EXAMPLE/DIAM#3", None, false);
    assert_eq!(rec_c.status.code(), Some(0));
    assert!(stdout_str(&rec_c).contains("Reconciled example/diam#3 in concert diam1"));

    let rec_d = run_reconcile_cmd(&seeded.repo, "diam1", "4", None, true);
    assert_eq!(rec_d.status.code(), Some(0));
    let jd = parse_stdout_json(&rec_d);
    assert_eq!(jd.get("reason"), Some(&JsonValue::Null));
    assert_eq!(
        jd.get("frontier_remaining").and_then(JsonValue::as_u64),
        Some(1)
    );
    let unlocked: Vec<&str> = jd
        .get("newly_unlocked")
        .and_then(JsonValue::as_array)
        .expect("arr")
        .iter()
        .filter_map(|e| json_str_field(e, "id"))
        .collect();
    assert_eq!(unlocked, vec!["example/diam#5"]);
    assert_eq!(
        jd.get("remaining_ejection_holds")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(0)
    );

    let no_hold = run_reconcile_cmd(&seeded.repo, "diam1", "4", None, false);
    assert_eq!(no_hold.status.code(), Some(1));
    assert!(stderr_str(&no_hold).contains("does not have an active ejection hold"));
}

#[test]
fn fifo_discovery_add_caps_evidence_and_lists_by_status() {
    // Oracle: conductor.sh cmd_discoveries + cmd_discovery_add (16 KiB cap, empty queue, open list).
    let tmp = TempDir::new("disc-add");
    let seeded = SeededConcert::create(
        &tmp,
        "disc1",
        "example/demo",
        "a",
        &[("example/demo#1", "Foundation", 0)],
        &[],
        None,
    );

    let empty_j = run_cli(
        &seeded.repo,
        &["discoveries", "--concert", "disc1", "--json"],
    );
    assert_eq!(parse_stdout_json(&empty_j), JsonValue::Array(Vec::new()));
    let empty_h = run_cli(&seeded.repo, &["discoveries", "--concert", "disc1"]);
    assert_eq!(
        stdout_str(&empty_h),
        "No discoveries (all) for concert disc1\n"
    );

    let ev_path = tmp.path().join("big-evidence.txt");
    fs::write(&ev_path, "x".repeat(20_000)).expect("write evidence");
    let ev_arg = ev_path.to_string_lossy().into_owned();
    let add1 = run_cli(
        &seeded.repo,
        &[
            "discovery-add",
            "--concert",
            "disc1",
            "--kind",
            "missing-edge",
            "--issue",
            "1",
            "--reason",
            "needs setup step",
            "--evidence",
            &ev_arg,
            "--json",
        ],
    );
    assert_eq!(add1.status.code(), Some(0), "stderr: {}", stderr_str(&add1));
    let j1 = parse_stdout_json(&add1);
    assert_eq!(json_str_field(&j1, "event"), Some("discovery-add"));
    assert_eq!(json_nested_str(&j1, "ticket", "id"), Some("D-001"));
    assert_eq!(
        json_nested_str(&j1, "ticket", "issue"),
        Some("example/demo#1")
    );
    assert_eq!(
        json_nested_str(&j1, "ticket", "evidence").map(str::len),
        Some(16_384)
    );

    let add2 = run_cli(
        &seeded.repo,
        &[
            "discovery-add",
            "--concert",
            "disc1",
            "--kind",
            "new-task",
            "--reason",
            "add lint check",
        ],
    );
    assert_eq!(add2.status.code(), Some(0));
    assert_eq!(
        stdout_str(&add2),
        "Added discovery D-002 (new-task) to concert disc1 (epoch 3)\n"
    );

    let list_open = run_cli(
        &seeded.repo,
        &["discoveries", "--concert", "disc1", "--status", "open"],
    );
    assert_eq!(
        stdout_str(&list_open),
        "D-001 [open] (missing-edge) example/demo#1: needs setup step\nD-002 [open] (new-task) -: add lint check\n"
    );
}

#[test]
fn discovery_resolve_and_ack_alias_transition_tickets_and_filter_statuses() {
    // Oracle: conductor.sh cmd_discovery_resolve + discovery-ack alias + --status filtering.
    let tmp = TempDir::new("disc-res");
    let seeded = SeededConcert::create(
        &tmp,
        "disc2",
        "example/demo",
        "a",
        &[("example/demo#1", "Foundation", 0)],
        &[],
        None,
    );
    for (kind, reason) in [("failed", "first"), ("blocked", "second")] {
        let out = run_cli(
            &seeded.repo,
            &[
                "discovery-add",
                "--concert",
                "disc2",
                "--kind",
                kind,
                "--reason",
                reason,
            ],
        );
        assert_eq!(out.status.code(), Some(0));
    }

    let res1 = run_cli_with_env(
        &seeded.repo,
        &[
            "discovery-resolve",
            "--concert",
            "disc2",
            "--id",
            "D-001",
            "--resolution",
            "fixed",
            "--json",
        ],
        &[("SYMPHONY_NOW", FIXED_NOW_2)],
    );
    assert_eq!(res1.status.code(), Some(0), "stderr: {}", stderr_str(&res1));
    let jr1 = parse_stdout_json(&res1);
    assert_eq!(json_str_field(&jr1, "event"), Some("discovery-resolve"));
    assert_eq!(json_nested_str(&jr1, "ticket", "status"), Some("resolved"));
    assert_eq!(
        json_nested_str(&jr1, "ticket", "resolved_at"),
        Some(FIXED_NOW_2)
    );

    let open = run_cli(
        &seeded.repo,
        &[
            "discoveries",
            "--concert",
            "disc2",
            "--status",
            "open",
            "--json",
        ],
    );
    assert_eq!(
        parse_stdout_json(&open).as_array().map(<[JsonValue]>::len),
        Some(1)
    );
    let resolved = run_cli(
        &seeded.repo,
        &[
            "discoveries",
            "--concert",
            "disc2",
            "--status",
            "resolved",
            "--json",
        ],
    );
    assert_eq!(
        parse_stdout_json(&resolved)
            .as_array()
            .map(<[JsonValue]>::len),
        Some(1)
    );

    let ack2 = run_cli(
        &seeded.repo,
        &[
            "discovery-ack",
            "--concert",
            "disc2",
            "--id",
            "D-002",
            "--resolution",
            "done",
        ],
    );
    assert_eq!(ack2.status.code(), Some(0));
    assert_eq!(
        stdout_str(&ack2),
        "Resolved discovery D-002 in concert disc2 (epoch 5)\n"
    );
}

#[test]
fn discovery_commands_reject_unknown_ticket_and_usage_errors() {
    // Oracle: conductor.sh discovery error exit codes (1 for missing ticket, 2 for usage errors).
    let tmp = TempDir::new("disc-err");
    let seeded = SeededConcert::create(
        &tmp,
        "discerr",
        "example/demo",
        "a",
        &[("example/demo#1", "Foundation", 0)],
        &[],
        None,
    );

    let missing = run_cli(
        &seeded.repo,
        &[
            "discovery-resolve",
            "--concert",
            "discerr",
            "--id",
            "D-999",
            "--resolution",
            "nope",
        ],
    );
    assert_eq!(missing.status.code(), Some(1));
    assert!(stderr_str(&missing).contains("not found"));

    assert_eq!(
        run_cli(
            &seeded.repo,
            &["discoveries", "--concert", "discerr", "--status", "bogus"]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_cli(
            &seeded.repo,
            &[
                "discovery-add",
                "--concert",
                "discerr",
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
            &seeded.repo,
            &[
                "discovery-add",
                "--concert",
                "discerr",
                "--kind",
                "failed",
                "--reason",
                "x",
                "--evidence",
                "/nonexistent/symphony-missing-file.txt"
            ]
        )
        .status
        .code(),
        Some(2)
    );
}

#[test]
fn conductor_commands_support_sha256_repos_help_flags_and_missing_git_locks() {
    // Oracle: issue #20/#23 SHA-256 parity, per-command --help (exit 0), and missing git-locks (exit 2).
    let tmp = TempDir::new("sha256-and-help");
    let seeded = SeededConcert::create(
        &tmp,
        "s256",
        "example/s256",
        "a",
        &[("example/s256#1", "SHA256 Task", 0)],
        &[],
        Some("sha256"),
    );

    let sha1 = seeded.board_task("example/s256#1", 1, "s256.txt", "sha256\n");
    assert_eq!(sha1.len(), 64, "SHA-256 merge OID must be 64 hex chars");

    let ej = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "s256",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "sha256 eject",
            "--json",
        ],
    );
    assert_eq!(ej.status.code(), Some(0), "stderr: {}", stderr_str(&ej));
    let ej_json = parse_stdout_json(&ej);
    assert_eq!(
        ej_json
            .get("revert_sha")
            .and_then(JsonValue::as_str)
            .map(str::len),
        Some(64)
    );

    // Every conductor subcommand supports --help with exit 0.
    for cmd in [
        "flip-train",
        "mark-landed",
        "eject",
        "reconcile",
        "discoveries",
        "discovery-add",
        "discovery-resolve",
        "discovery-ack",
    ] {
        let help = run_cli(&seeded.repo, &[cmd, "--help"]);
        assert_eq!(help.status.code(), Some(0), "{cmd} --help failed");
        assert!(stdout_str(&help).contains("usage: git symphony"));
    }

    // Missing git-locks (with git still on PATH) fails closed with exit 2 and install hint.
    let fake_bin = tmp.path().join("only-git-bin");
    fs::create_dir_all(&fake_bin).expect("mkdir fake_bin");
    let git_path = Command::new("which")
        .arg("git")
        .output()
        .expect("which git");
    assert!(git_path.status.success());
    let real_git = PathBuf::from(String::from_utf8_lossy(&git_path.stdout).trim());
    std::os::unix::fs::symlink(&real_git, fake_bin.join("git")).expect("symlink git");

    let no_locks = run_cli_with_env(
        &seeded.repo,
        &["discoveries", "--concert", "s256"],
        &[
            ("PATH", &fake_bin.to_string_lossy()),
            ("SYMPHONY_NOW", FIXED_NOW),
        ],
    );
    assert_eq!(no_locks.status.code(), Some(2));
    assert!(
        stderr_str(&no_locks).contains("https://github.com/git-stunts/locks"),
        "expected git-locks install hint in stderr: {}",
        stderr_str(&no_locks)
    );
}

#[test]
fn eject_verified_adopted_entry_human_output_and_ambiguous_selector_rejection() {
    // Oracle: test_symphony.sh verified adopted entry eject + common.sh ambiguous numeric selector exit 2.
    let tmp = TempDir::new("adopted-and-ambig");
    let seeded = SeededConcert::create(
        &tmp,
        "adver",
        "example/a",
        "a",
        &[
            ("example/a#1", "Repo A #1", 0),
            ("example/b#1", "Repo B #1", 0),
        ],
        &[],
        None,
    );
    let sha1 = seeded.board_task("example/a#1", 1, "ad.txt", "adopted\n");

    // Mark entry as adopted WITH verified merge_sha.
    let mut st = seeded.read_state();
    if let Some(entries) = st.train_issues.get_mut("a") {
        for e in entries.iter_mut() {
            if e.issue == "example/a#1" {
                e.adopted = Some(true);
                e.branch = None;
            }
        }
    }
    seeded.write_state(&st);

    // Ambiguous bare numeric selector `--issue 1` must fail with exit 2 before mutation.
    let ambig = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "adver",
            "--train",
            "a",
            "--issue",
            "1",
            "--merge-sha",
            &sha1,
            "--reason",
            "ambiguous",
        ],
    );
    assert_eq!(ambig.status.code(), Some(2));
    assert!(stderr_str(&ambig).contains("ambiguous numeric issue selector"));
    assert!(seeded.train_wt.join("ad.txt").is_file());

    // Qualified selector succeeds on verified adopted entry (human output mode).
    let ej_human = run_cli(
        &seeded.repo,
        &[
            "eject",
            "--concert",
            "adver",
            "--train",
            "a",
            "--issue",
            "example/a#1",
            "--merge-sha",
            &sha1,
            "--reason",
            "adopted regression",
        ],
    );
    assert_eq!(
        ej_human.status.code(),
        Some(0),
        "stderr: {}",
        stderr_str(&ej_human)
    );
    let out_txt = stdout_str(&ej_human);
    assert!(out_txt.contains("Ejected example/a#1 from train/adver/a"));
    assert!(out_txt.contains("impacted_merged:  none"));
    assert!(out_txt.contains("impacted_claimed: none"));
    assert!(out_txt.contains("ejection_holds:   none"));
    assert!(!seeded.train_wt.join("ad.txt").exists());

    // Verify git-locks doctor reports healthy (zero leaked locks).
    let doctor = Command::new("git-locks")
        .current_dir(&seeded.repo)
        .env("GIT_LOCKS_STORE", "self")
        .arg("doctor")
        .output()
        .expect("git-locks doctor");
    assert!(doctor.status.success());
    let doc_json = parse_json(&stdout_str(&doctor)).expect("doctor json");
    assert_eq!(
        doc_json.get("healthy").and_then(JsonValue::as_bool),
        Some(true)
    );
}
