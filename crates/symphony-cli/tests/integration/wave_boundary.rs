//! Black-box CLI integration tests for the anti-chain wave-boundary boarding invariant in
//! `git symphony merge-to-train` (Issue #25).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "CLI integration tests assert end-to-end process behavior loudly"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use symphony_core::json::{JsonValue, parse_json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const FIXED_NOW: &str = "2026-12-29T18:30:00Z";
const DIAMOND_HASH: &str = "4444444444444444444444444444444444444444444444444444444444444444";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-wave-{label}-{pid}-{id}"));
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
    Command::new(cli_bin())
        .current_dir(cwd)
        .args(args)
        .env("SYMPHONY_NOW", FIXED_NOW)
        .env("SYMPHONY_HOLDER", "wave-test")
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

fn ref_exists(repo: &Path, reference: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["show-ref", "--verify", "--quiet", reference])
        .status()
        .expect("git show-ref")
        .success()
}

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("mkdir repo");
    git_ok(dir, &["init", "-q", "-b", "main"]);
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

fn write_diamond_dag_and_plan(dag_path: &Path, plan_path: &Path) {
    let dag = format!(
        r#"{{
  "_schema": {{ "id": "taskalisk.dag", "version": "1.0.0" }},
  "artifact_hash": "{DIAMOND_HASH}",
  "source": {{ "repository": "example/wave", "roots": [] }},
  "nodes": [
    {{ "id": "example/wave#1", "title": "Root U", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/wave#2", "title": "Branch V1", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/wave#3", "title": "Branch V2", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": 3, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/wave#4", "title": "Join Z", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": 4, "milestone": null, "opaque": false, "untrusted": false }},
    {{ "id": "example/wave#5", "title": "Sibling S", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 5, "milestone": null, "opaque": false, "untrusted": false }}
  ],
  "edges": {{
    "declared": [
      {{ "from": "example/wave#1", "to": "example/wave#2" }},
      {{ "from": "example/wave#1", "to": "example/wave#3" }},
      {{ "from": "example/wave#2", "to": "example/wave#4" }},
      {{ "from": "example/wave#3", "to": "example/wave#4" }}
    ],
    "reduced": [
      {{ "from": "example/wave#1", "to": "example/wave#2" }},
      {{ "from": "example/wave#1", "to": "example/wave#3" }},
      {{ "from": "example/wave#2", "to": "example/wave#4" }},
      {{ "from": "example/wave#3", "to": "example/wave#4" }}
    ],
    "redundant": [],
    "completed": []
  }},
  "waves": [],
  "frontier": ["example/wave#1", "example/wave#5"],
  "critical_path": ["example/wave#1", "example/wave#2", "example/wave#4"]
}}"#
    );
    let plan = format!(
        concat!(
            r#"{{"_schema":{{"id":"taskalisk.plan","version":"1.5.0"}},"event":"plan","t":1798470000000,"seq":1,"run":"01WAVE00000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"{hash}"}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.frontier_node","version":"1.1.0"}},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01WAVE00000000000000000001","rank":1,"wave":0,"id":"example/wave#1","title":"Root U","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.frontier_node","version":"1.1.0"}},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01WAVE00000000000000000001","rank":5,"wave":0,"id":"example/wave#5","title":"Sibling S","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.node","version":"1.1.0"}},"event":"node","t":1798470000003,"seq":4,"run":"01WAVE00000000000000000001","wave":1,"id":"example/wave#2","title":"Branch V1","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.node","version":"1.1.0"}},"event":"node","t":1798470000004,"seq":5,"run":"01WAVE00000000000000000001","wave":1,"id":"example/wave#3","title":"Branch V2","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.node","version":"1.1.0"}},"event":"node","t":1798470000005,"seq":6,"run":"01WAVE00000000000000000001","wave":2,"id":"example/wave#4","title":"Join Z","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}}"#,
            "\n",
            r#"{{"_schema":{{"id":"taskalisk.batch","version":"1.1.0"}},"event":"batch","t":1798470000006,"seq":7,"run":"01WAVE00000000000000000001","members":["example/wave#1","example/wave#5"],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}}"#,
            "\n"
        ),
        hash = DIAMOND_HASH
    );
    fs::write(dag_path, dag).expect("write dag");
    fs::write(plan_path, plan).expect("write plan");
}

fn claim_task(repo: &Path, concert: &str, holder: &str) -> (String, PathBuf, String) {
    let out = parse_stdout_json(&run_cli(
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
    let issue = out
        .get("issue")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    let wt = PathBuf::from(out.get("worktree").and_then(JsonValue::as_str).unwrap());
    let br = out
        .get("branch")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    (issue, wt, br)
}

#[test]
fn wave_boundary_golden_refuses_child_preserves_claim_and_boards_after_flip_train() {
    // Oracle: Issue #25 golden test plan — u boards on a -> v claims immediately -> v merge-to-train
    // refuses with wave_boundary + train_ready_to_depart: true -> flip-train a->b -> v boards on b.
    let tmp = TempDir::new("golden");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    init_git_repo(&repo);
    write_diamond_dag_and_plan(&dag, &plan);

    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "wb1",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--max-in-flight-trains",
            "2",
            "--json",
        ],
    ));

    // 1. Claim and board U (#1) on train a.
    let (u_id, u_wt, u_br) = claim_task(&repo, "wb1", "w1");
    assert_eq!(u_id, "example/wave#1");
    commit_file(&u_wt, "u.txt", "u\n", "implement U");
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "wb1",
            "--issue",
            "1",
            "--branch",
            &u_br,
            "--json",
        ],
    ));

    // 2. Claim V1 (#2) immediately at rolling-frontier speed and commit work.
    let (v1_id, v1_wt, v1_br) = claim_task(&repo, "wb1", "w2");
    assert_eq!(v1_id, "example/wave#2");
    commit_file(&v1_wt, "v1.txt", "v1\n", "implement V1");

    let train_a_wt = wt.join("wb1/train-a");
    let head_a_before = git_ok(&train_a_wt, &["rev-parse", "HEAD"]);
    let state_before = git_ok(&repo, &["rev-parse", "refs/symphony/concerts/wb1/state"]);

    // 3. Boarding V1 on train a MUST exit 1, emit reason: "wave_boundary" + train_ready_to_depart: true,
    //    and preserve claim, branch, worktree, train HEAD, and concert state!
    let refused_json_out = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "wb1",
            "--issue",
            "2",
            "--branch",
            &v1_br,
            "--json",
        ],
    );
    assert_eq!(refused_json_out.status.code(), Some(1));
    let refusal_json = parse_json(&stdout_str(&refused_json_out)).expect("structured refusal JSON");
    assert_eq!(
        refusal_json.get("ok").and_then(JsonValue::as_bool),
        Some(false)
    );
    assert_eq!(
        refusal_json.get("reason").and_then(JsonValue::as_str),
        Some("wave_boundary")
    );
    assert_eq!(
        refusal_json
            .get("train_ready_to_depart")
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        refusal_json.get("active_train").and_then(JsonValue::as_str),
        Some("train/wb1/a")
    );
    let blockers: Vec<&str> = refusal_json
        .get("blocking_boarded_issues")
        .and_then(JsonValue::as_array)
        .expect("blocking_boarded_issues array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(blockers, vec!["example/wave#1"]);

    let err_txt = stderr_str(&refused_json_out);
    assert!(err_txt.contains("wave_boundary"));
    assert!(err_txt.contains("example/wave#1"));
    assert!(err_txt.contains("flip-train"));

    // Claim, branch, worktree, train HEAD, and concert state are untouched.
    assert!(ref_exists(&repo, "refs/symphony/claims/q/example/wave/2"));
    assert!(ref_exists(&repo, &format!("refs/heads/{v1_br}")));
    assert!(v1_wt.join("v1.txt").is_file());
    assert!(!train_a_wt.join("v1.txt").exists());
    assert_eq!(git_ok(&train_a_wt, &["rev-parse", "HEAD"]), head_a_before);
    assert_eq!(
        git_ok(&repo, &["rev-parse", "refs/symphony/concerts/wb1/state"]),
        state_before
    );

    // 4. Flip train a -> b, then retry merge-to-train for V1 -> exits 0 onto train/wb1/b!
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &["flip-train", "--concert", "wb1", "--json"],
    ));
    let boarded_v1 = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "wb1",
            "--issue",
            "2",
            "--branch",
            &v1_br,
            "--json",
        ],
    ));
    assert_eq!(
        boarded_v1.get("train_branch").and_then(JsonValue::as_str),
        Some("train/wb1/b")
    );
    assert!(wt.join("wb1/train-b/v1.txt").is_file());
    assert!(!train_a_wt.join("v1.txt").exists());
}

#[test]
fn wave_boundary_diamond_dag_and_adopted_transitive_prereq_enforce_clean_trains() {
    // Oracle: Issue #25 edges + stress — transitive prereq on adopted train refuses v until flip-train;
    // diamond DAG produces 3 anti-chain trains [u, s], [v1, v2], [z] with zero cross-layer mixing.
    let tmp = TempDir::new("diamond");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("dag.json");
    let plan = tmp.path().join("plan.jsonl");
    init_git_repo(&repo);
    write_diamond_dag_and_plan(&dag, &plan);

    // (a) Full diamond DAG workflow: [U, S] on train a, [V1, V2] on train b, [Z] on train c.
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "init",
            "--concert",
            "dia",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt.to_str().unwrap(),
            "--max-in-flight-trains",
            "2",
            "--json",
        ],
    ));

    // Wave 0: U (#1) and sibling S (#5) both board on train a without a flip!
    let (u_id, u_wt, u_br) = claim_task(&repo, "dia", "w1");
    assert_eq!(u_id, "example/wave#1");
    commit_file(&u_wt, "u.txt", "u\n", "U");
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dia",
            "--issue",
            "1",
            "--branch",
            &u_br,
            "--json",
        ],
    ));

    let (v1_id, v1_wt, v1_br) = claim_task(&repo, "dia", "w2");
    assert_eq!(v1_id, "example/wave#2");
    let (v2_id, v2_wt, v2_br) = claim_task(&repo, "dia", "w3");
    assert_eq!(v2_id, "example/wave#3");
    let (s_id, s_wt, s_br) = claim_task(&repo, "dia", "w4");
    assert_eq!(s_id, "example/wave#5");
    commit_file(&s_wt, "s.txt", "s\n", "S");
    let m_s = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dia",
            "--issue",
            "5",
            "--branch",
            &s_br,
            "--json",
        ],
    ));
    assert_eq!(m_s.get("train").and_then(JsonValue::as_str), Some("a"));

    // Flip a -> b; board both Wave 1 siblings V1 (#2) and V2 (#3) on train b.
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &["flip-train", "--concert", "dia", "--json"],
    ));
    commit_file(&v1_wt, "v1.txt", "v1\n", "V1");
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dia",
            "--issue",
            "2",
            "--branch",
            &v1_br,
            "--json",
        ],
    ));
    commit_file(&v2_wt, "v2.txt", "v2\n", "V2");
    let _ = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dia",
            "--issue",
            "3",
            "--branch",
            &v2_br,
            "--json",
        ],
    ));

    // Wave 2: Z (#4) claims immediately, refuses on train b, then boards on train c after flip.
    let (z_id, z_wt, z_br) = claim_task(&repo, "dia", "w5");
    assert_eq!(z_id, "example/wave#4");
    commit_file(&z_wt, "z.txt", "z\n", "Z");
    let z_ref = run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dia",
            "--issue",
            "4",
            "--branch",
            &z_br,
        ],
    );
    assert_eq!(z_ref.status.code(), Some(1));
    assert!(stderr_str(&z_ref).contains("wave_boundary"));
    assert!(stderr_str(&z_ref).contains("example/wave#2"));
    assert!(stderr_str(&z_ref).contains("example/wave#3"));

    let _ = parse_stdout_json(&run_cli(
        &repo,
        &["flip-train", "--concert", "dia", "--json"],
    ));
    let m_z = parse_stdout_json(&run_cli(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "dia",
            "--issue",
            "4",
            "--branch",
            &z_br,
            "--json",
        ],
    ));
    assert_eq!(m_z.get("train").and_then(JsonValue::as_str), Some("c"));

    // Verify clean anti-chain partition in status --json!
    let st = parse_stdout_json(&run_cli(&repo, &["status", "--concert", "dia", "--json"]));
    let issues_on = |slug: &str| -> Vec<String> {
        st.get("train_issues")
            .and_then(|m| m.get(slug))
            .and_then(JsonValue::as_array)
            .expect("train array")
            .iter()
            .filter_map(|r| r.get("issue").and_then(JsonValue::as_str))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(issues_on("a"), vec!["example/wave#1", "example/wave#5"]);
    assert_eq!(issues_on("b"), vec!["example/wave#2", "example/wave#3"]);
    assert_eq!(issues_on("c"), vec!["example/wave#4"]);

    // (b) Adopted train with transitive prerequisites pre-boarded: u (#1) and v1 (#2) and v2 (#3)
    //     on adopted train/adopt -> z (#4) refused due to transitive wave_boundary until flip-train!
    let repo2 = tmp.path().join("repo2");
    let wt2 = tmp.path().join("wt2");
    init_git_repo(&repo2);
    git_ok(&repo2, &["checkout", "-q", "-b", "train/adopt"]);
    commit_file(&repo2, "pre.txt", "preboarded\n", "preboarded 1,2,3");
    git_ok(&repo2, &["checkout", "-q", "main"]);
    let _ = parse_stdout_json(&run_cli(
        &repo2,
        &[
            "init",
            "--concert",
            "adwb",
            "--dag-file",
            dag.to_str().unwrap(),
            "--plan-file",
            plan.to_str().unwrap(),
            "--worktrees",
            wt2.to_str().unwrap(),
            "--adopt-train",
            "train/adopt",
            "--boarded",
            "1,2,3",
            "--json",
        ],
    ));
    let (az_id, az_wt, az_br) = claim_task(&repo2, "adwb", "w1");
    assert_eq!(az_id, "example/wave#4");
    commit_file(&az_wt, "z.txt", "z\n", "Z");
    let az_ref = run_cli(
        &repo2,
        &[
            "merge-to-train",
            "--concert",
            "adwb",
            "--issue",
            "4",
            "--branch",
            &az_br,
            "--json",
        ],
    );
    assert_eq!(az_ref.status.code(), Some(1));
    let az_json = parse_json(&stdout_str(&az_ref)).expect("refusal json");
    let az_blockers: Vec<&str> = az_json
        .get("blocking_boarded_issues")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        az_blockers,
        vec!["example/wave#1", "example/wave#2", "example/wave#3"]
    );

    // Help text documents wave_boundary refusal.
    let help = run_cli(&repo2, &["merge-to-train", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(stdout_str(&help).contains("wave_boundary"));
}
