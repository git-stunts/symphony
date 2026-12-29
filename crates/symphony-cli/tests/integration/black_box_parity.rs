//! End-to-end black-box parity tests exercising the compiled `git-symphony` binary
//! across converted graph probes, case-changed refresh holds, ref-slug encoding,
//! two-clone remote resource admission CAS, and minimal-PATH execution without `jq`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use symphony_core::json::{JsonValue, parse_json};
use symphony_core::metadata::{PROGRAM_NAME, VERSION};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "symphony-parity-{label}-{}-{seq}",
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

fn commit_file(wt: &Path, rel: &str, content: &str, msg: &str) {
    fs::write(wt.join(rel), content).expect("write commit file");
    git_in(wt, &["add", "--", rel]);
    git_in(wt, &["commit", "-qm", msg]);
}

fn seed_json_ref(repo: &Path, refname: &str, json: &str, msg: &str) {
    let mut hash_child = Command::new("git")
        .current_dir(repo)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn git hash-object");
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
        .expect("spawn git mktree");
    tree_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(format!("100644 blob {blob}\tpayload.json\n").as_bytes())
        .expect("write tree line");
    let tree_out = tree_child.wait_with_output().expect("wait mktree");
    assert!(tree_out.status.success(), "mktree failed");
    let tree = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();

    let commit_out = git_in(repo, &["commit-tree", &tree, "-m", msg]);
    let commit = String::from_utf8_lossy(&commit_out.stdout)
        .trim()
        .to_owned();
    git_in(repo, &["update-ref", refname, &commit]);
}

fn ref_exists(repo: &Path, refname: &str) -> bool {
    Command::new("git")
        .current_dir(repo)
        .args(["show-ref", "--verify", "--quiet", refname])
        .status()
        .expect("run show-ref")
        .success()
}

fn symphony(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_git-symphony"))
        .current_dir(repo)
        .args(args)
        .env("SYMPHONY_NOW", "2026-12-28T00:00:00Z")
        .env("SYMPHONY_LOCK_TTL", "30")
        .env("SYMPHONY_LOCK_WAIT", "10")
        .env("SYMPHONY_HOLDER", "parity-runner")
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
    let text = String::from_utf8_lossy(&out.stdout);
    parse_json(text.trim()).expect("valid json output")
}

fn array_ids(val: &JsonValue) -> Vec<String> {
    val.as_array()
        .expect("json array")
        .iter()
        .map(|entry| {
            entry
                .get("id")
                .and_then(JsonValue::as_str)
                .expect("entry id")
                .to_owned()
        })
        .collect()
}

fn claim_and_board(repo: &Path, concert: &str, holder: &str, file: &str, issue: &str) -> String {
    let claimed = symphony_json(
        repo,
        &[
            "claim-next",
            "--concert",
            concert,
            "--holder",
            holder,
            "--json",
        ],
    );
    let wt = PathBuf::from(
        claimed
            .get("worktree")
            .and_then(JsonValue::as_str)
            .expect("wt"),
    );
    let br = claimed
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("br")
        .to_owned();
    commit_file(&wt, file, "payload\n", &format!("implement {issue}"));
    let merged = symphony_json(
        repo,
        &[
            "merge-to-train",
            "--concert",
            concert,
            "--issue",
            issue,
            "--branch",
            &br,
            "--json",
        ],
    );
    merged
        .get("merge_sha")
        .and_then(JsonValue::as_str)
        .expect("merge_sha")
        .to_owned()
}

#[test]
fn converted_probe_repo_scope_claim_does_not_hide_other_repo_same_number() {
    // Oracle: test/test_repo_scope_and_claims.sh test_issue2_unscoped_graph_probe_and_init_scope_enforcement
    let tmp = TempDir::new("repo-scope-probe");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag = tmp.path().join("ambig.json");
    setup_repo(&repo);
    fs::write(
        &dag,
        r#"{"nodes":[{"id":"x/one#42"},{"id":"x/two#42"}],"edges":{"declared":[]}}"#,
    )
    .expect("write dag");

    let dag_s = dag.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    let amb = symphony(
        &repo,
        &[
            "init",
            "--concert",
            "amb1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
        ],
    );
    assert_eq!(amb.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&amb.stderr).contains("ambiguous execution scope"));

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "probe2",
            "--dag-file",
            &dag_s,
            "--repo",
            "x/two",
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );
    seed_json_ref(
        &repo,
        "refs/symphony/claims/q/x/one/42",
        r#"{"issue":"x/one#42","issue_num":42,"concert_id":"other"}"#,
        "claim x/one#42",
    );

    let frontier = symphony_json(&repo, &["frontier", "--concert", "probe2", "--json"]);
    assert_eq!(array_ids(&frontier), vec![String::from("x/two#42")]);
}

#[test]
fn converted_probe_exclusive_hold_and_host_scope_conflict_rules() {
    // Oracle: test/test_resource_admission.sh exclusive hold and host/ cross-repo hold probes.
    let tmp = TempDir::new("hold-probes");

    let repo1 = tmp.path().join("repo1");
    let wt1 = tmp.path().join("wt1");
    let dag1 = tmp.path().join("hold.json");
    setup_repo(&repo1);
    fs::write(
        &dag1,
        r#"{"nodes":[{"id":"x/y#1","holds":["device/gpu"]},{"id":"x/y#2","holds":["device/gpu"]}],"edges":{"declared":[]}}"#,
    )
    .expect("write hold dag");
    let _ = symphony_json(
        &repo1,
        &[
            "init",
            "--concert",
            "holdprobe",
            "--dag-file",
            &dag1.to_string_lossy(),
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt1.to_string_lossy(),
            "--json",
        ],
    );
    seed_json_ref(
        &repo1,
        "refs/symphony/claims/q/x/y/1",
        r#"{"issue":"x/y#1","issue_num":1,"concert_id":"holdprobe"}"#,
        "claim x/y#1",
    );
    let f1 = symphony_json(&repo1, &["frontier", "--concert", "holdprobe", "--json"]);
    assert_eq!(array_ids(&f1), Vec::<String>::new());

    let repo2 = tmp.path().join("repo2");
    let wt2 = tmp.path().join("wt2");
    let dag2 = tmp.path().join("host.json");
    setup_repo(&repo2);
    fs::write(
        &dag2,
        r#"{"nodes":[{"id":"x/one#1","holds":["host/gpu","device/local"]},{"id":"x/two#1","holds":["host/gpu/0"]},{"id":"x/two#2","holds":["device/local"]}],"edges":{"declared":[]}}"#,
    )
    .expect("write host dag");
    let _ = symphony_json(
        &repo2,
        &[
            "init",
            "--concert",
            "hostprobe",
            "--dag-file",
            &dag2.to_string_lossy(),
            "--repo",
            "x/two",
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt2.to_string_lossy(),
            "--json",
        ],
    );
    seed_json_ref(
        &repo2,
        "refs/symphony/claims/q/x/one/1",
        r#"{"issue":"x/one#1","issue_num":1,"concert_id":"other"}"#,
        "claim x/one#1",
    );
    let f2 = symphony_json(&repo2, &["frontier", "--concert", "hostprobe", "--json"]);
    assert_eq!(array_ids(&f2), vec![String::from("x/two#2")]);
}

#[test]
fn converted_probe_duplicate_meters_and_refresh_union_hold_retention() {
    // Oracle: test/test_resource_admission.sh duplicate meter summation and snapshot+refreshed union probes.
    let tmp = TempDir::new("meter-union-probes");

    let repo_dup = tmp.path().join("repo-dup");
    let wt_dup = tmp.path().join("wt-dup");
    let dag_dup = tmp.path().join("dup.json");
    setup_repo(&repo_dup);
    fs::write(
        &dag_dup,
        r#"{"nodes":[{"id":"x/y#1","holds":[],"meters":["gpu","gpu"]}],"edges":{"declared":[]}}"#,
    )
    .expect("write dup dag");
    let _ = symphony_json(
        &repo_dup,
        &[
            "init",
            "--concert",
            "dup1",
            "--dag-file",
            &dag_dup.to_string_lossy(),
            "--sem-capacity",
            "gpu=1",
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_dup.to_string_lossy(),
            "--json",
        ],
    );
    let st_dup = symphony_json(&repo_dup, &["status", "--concert", "dup1", "--json"]);
    assert_eq!(
        st_dup
            .get("frontier")
            .and_then(JsonValue::as_array)
            .map(<[_]>::len),
        Some(0)
    );
    let reason = st_dup
        .get("withheld")
        .and_then(JsonValue::as_array)
        .and_then(|arr| arr.first())
        .and_then(|w| w.get("reasons"))
        .and_then(JsonValue::as_array)
        .and_then(|arr| arr.first())
        .and_then(JsonValue::as_str);
    assert_eq!(
        reason,
        Some("meter gpu capacity exceeded (used 0 + need 2 > capacity 1)")
    );

    let repo_union = tmp.path().join("repo-union");
    let wt_union = tmp.path().join("wt-union");
    let dag_union = tmp.path().join("union.json");
    setup_repo(&repo_union);
    fs::write(
        &dag_union,
        r#"{"nodes":[{"id":"x/y#1","holds":["device/new"],"meters":[{"name":"gpu","slots":2}]},{"id":"x/y#2","holds":["device/old"]},{"id":"x/y#3","holds":["device/new"]},{"id":"x/y#4","meters":[{"name":"gpu","slots":1}]}],"edges":{"declared":[]}}"#,
    )
    .expect("write union dag");
    let _ = symphony_json(
        &repo_union,
        &[
            "init",
            "--concert",
            "union1",
            "--dag-file",
            &dag_union.to_string_lossy(),
            "--sem-capacity",
            "gpu=2",
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt_union.to_string_lossy(),
            "--json",
        ],
    );
    seed_json_ref(
        &repo_union,
        "refs/symphony/claims/q/x/y/1",
        r#"{"issue":"x/y#1","issue_num":1,"concert_id":"union1","holds":["device/old"],"meters":[{"name":"gpu","slots":1}]}"#,
        "snapshot claim x/y#1",
    );
    let st_union = symphony_json(&repo_union, &["status", "--concert", "union1", "--json"]);
    assert_eq!(
        st_union
            .get("frontier")
            .and_then(JsonValue::as_array)
            .map(<[_]>::len),
        Some(0)
    );
    let mut withheld_ids = array_ids(st_union.get("withheld").expect("withheld"));
    withheld_ids.sort();
    assert_eq!(
        withheld_ids,
        vec![
            String::from("x/y#2"),
            String::from("x/y#3"),
            String::from("x/y#4"),
        ]
    );
}

#[test]
fn converted_probe_three_node_ejection_impact_and_transitive_blocking() {
    // Oracle: test/test_ejection_holds.sh test_issue1_three_node_regression_probe
    let tmp = TempDir::new("eject-probe");
    let repo1 = tmp.path().join("repo1");
    let wt1 = tmp.path().join("wt1");
    let repo2 = tmp.path().join("repo2");
    let wt2 = tmp.path().join("wt2");
    let dag = tmp.path().join("probe.json");
    setup_repo(&repo1);
    setup_repo(&repo2);
    fs::write(
        &dag,
        r#"{"nodes":[{"id":"x/y#1"},{"id":"x/y#2"},{"id":"x/y#3"}],"edges":{"declared":[{"from":"x/y#1","to":"x/y#2"},{"from":"x/y#2","to":"x/y#3"}]}}"#,
    )
    .expect("write probe dag");
    let dag_s = dag.to_string_lossy().into_owned();

    let _ = symphony_json(
        &repo1,
        &[
            "init",
            "--concert",
            "pr1",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt1.to_string_lossy(),
            "--json",
        ],
    );
    let _ = symphony_json(
        &repo1,
        &["claim-next", "--concert", "pr1", "--holder", "w1", "--json"],
    );
    let _ = symphony_json(
        &repo1,
        &[
            "park",
            "--concert",
            "pr1",
            "--issue",
            "x/y#1",
            "--kind",
            "blocked",
            "--reason",
            "probe",
            "--json",
        ],
    );
    let f_pending = symphony_json(&repo1, &["frontier", "--concert", "pr1", "--json"]);
    assert_eq!(array_ids(&f_pending), Vec::<String>::new());

    let _ = symphony_json(
        &repo2,
        &[
            "init",
            "--concert",
            "pr2",
            "--dag-file",
            &dag_s,
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt2.to_string_lossy(),
            "--json",
        ],
    );
    let sha_a = claim_and_board(&repo2, "pr2", "w1", "a.txt", "x/y#1");
    let _ = symphony_json(&repo2, &["flip-train", "--concert", "pr2", "--json"]);
    let _ = claim_and_board(&repo2, "pr2", "w1", "b.txt", "x/y#2");

    let ej = symphony_json(
        &repo2,
        &[
            "eject",
            "--concert",
            "pr2",
            "--train",
            "a",
            "--issue",
            "x/y#1",
            "--merge-sha",
            &sha_a,
            "--reason",
            "probe eject",
            "--json",
        ],
    );
    let impacted: Vec<&str> = ej
        .get("impacted_merged")
        .and_then(JsonValue::as_array)
        .expect("impacted_merged")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(impacted, vec!["x/y#2"]);

    let f_boarded = symphony_json(&repo2, &["frontier", "--concert", "pr2", "--json"]);
    assert_eq!(array_ids(&f_boarded), Vec::<String>::new());
}

fn write_chain_dag_and_plan(dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let dag_lower = dir.join("dag-lower.json");
    let plan_lower = dir.join("plan-lower.jsonl");
    let dag_upper = dir.join("dag-upper.json");
    let plan_upper = dir.join("plan-upper.jsonl");
    let dag_text = r#"{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "1111111111111111111111111111111111111111111111111111111111111111",
  "source": { "repository": "example/chain", "roots": [] },
  "nodes": [
    { "id": "example/chain#1", "title": "Task A", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/chain#2", "title": "Task B", "state": "blocked", "status": "open", "wave": 1 },
    { "id": "example/chain#3", "title": "Task C", "state": "blocked", "status": "open", "wave": 2 }
  ],
  "edges": {
    "declared": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "reduced": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ]
  },
  "frontier": ["example/chain#1"]
}"#;
    let plan_text = concat!(
        r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","ok":true,"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":1,"wave":0,"id":"example/chain#1","status":"open","holds":[],"meters":[]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"wave":1,"id":"example/chain#2","status":"open","holds":[],"meters":[]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"wave":2,"id":"example/chain#3","status":"open","holds":[],"meters":[]}"#,
        "\n",
        r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
        "\n",
    );
    fs::write(&dag_lower, dag_text).expect("write dag lower");
    fs::write(&plan_lower, plan_text).expect("write plan lower");
    fs::write(
        &dag_upper,
        dag_text.replace("example/chain", "EXAMPLE/CHAIN"),
    )
    .expect("dag upper");
    fs::write(
        &plan_upper,
        plan_text.replace("example/chain", "EXAMPLE/CHAIN"),
    )
    .expect("plan upper");
    (dag_lower, plan_lower, dag_upper, plan_upper)
}

fn reconcile_ok(repo: &Path, concert: &str, issue: &str, reason: &str) {
    let _ = symphony_json(
        repo,
        &[
            "reconcile",
            "--concert",
            concert,
            "--issue",
            issue,
            "--reason",
            reason,
            "--json",
        ],
    );
}

fn setup_case_refresh_fixture(tmp_dir: &Path) -> (PathBuf, String, String, PathBuf, PathBuf) {
    let repo = tmp_dir.join("repo");
    let wt = tmp_dir.join("wt");
    setup_repo(&repo);
    let (dag_lower, plan_lower, dag_upper, plan_upper) = write_chain_dag_and_plan(tmp_dir);

    let dag_l = dag_lower.to_string_lossy();
    let plan_l = plan_lower.to_string_lossy();
    let wt_s = wt.to_string_lossy();
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "ejcase",
            "--dag-file",
            &dag_l,
            "--plan-file",
            &plan_l,
            "--worktrees",
            &wt_s,
            "--json",
        ],
    );
    let shaa = claim_and_board(&repo, "ejcase", "w1", "a.txt", "example/chain#1");
    let _ = symphony_json(&repo, &["flip-train", "--concert", "ejcase", "--json"]);
    let _ = claim_and_board(&repo, "ejcase", "w1", "b.txt", "example/chain#2");

    let cc = symphony_json(
        &repo,
        &[
            "claim-next",
            "--concert",
            "ejcase",
            "--holder",
            "w3",
            "--json",
        ],
    );
    let wtc = PathBuf::from(cc.get("worktree").and_then(JsonValue::as_str).expect("wtc"));
    let brc = cc
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("brc")
        .to_owned();
    commit_file(&wtc, "c.txt", "C\n", "C");
    (repo, shaa, brc, dag_upper, plan_upper)
}

#[test]
fn case_changed_refresh_retains_ejection_holds_and_reconciles_uppercase_ids() {
    // Oracle: test/test_ejection_holds.sh test_issue1_case_changed_refresh_keeps_hold_and_foreign_claim_not_written_as_local_hold
    let tmp = TempDir::new("case-refresh");
    let (repo, shaa, brc, dag_upper, plan_upper) = setup_case_refresh_fixture(tmp.path());

    let _ = symphony_json(
        &repo,
        &[
            "eject",
            "--concert",
            "ejcase",
            "--train",
            "a",
            "--issue",
            "example/chain#1",
            "--merge-sha",
            &shaa,
            "--reason",
            "A bad",
            "--json",
        ],
    );
    let _ = symphony_json(
        &repo,
        &[
            "refresh-dag",
            "--concert",
            "ejcase",
            "--dag-file",
            &dag_upper.to_string_lossy(),
            "--plan-file",
            &plan_upper.to_string_lossy(),
            "--json",
        ],
    );

    let refused = symphony(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "ejcase",
            "--issue",
            "EXAMPLE/CHAIN#3",
            "--branch",
            &brc,
        ],
    );
    assert_eq!(refused.status.code(), Some(1));

    let _ = symphony_json(
        &repo,
        &[
            "unpark",
            "--concert",
            "ejcase",
            "--issue",
            "EXAMPLE/CHAIN#1",
            "--json",
        ],
    );
    let _ = claim_and_board(&repo, "ejcase", "w1", "a2.txt", "EXAMPLE/CHAIN#1");
    reconcile_ok(&repo, "ejcase", "EXAMPLE/CHAIN#2", "B ok");
    reconcile_ok(&repo, "ejcase", "EXAMPLE/CHAIN#3", "C ok");

    let st = symphony_json(&repo, &["status", "--concert", "ejcase", "--json"]);
    assert_eq!(
        st.get("ejection_holds")
            .and_then(JsonValue::as_object)
            .map(std::collections::BTreeMap::len),
        Some(0)
    );
}

#[test]
fn dot_lock_repo_encodes_claim_ref_safely() {
    // Oracle: test/test_repo_scope_and_claims.sh test_issue2_ref_encoding_dot_lock_and_numeric_owner_namespace_safety
    let tmp = TempDir::new("ref-dot-lock");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag_lock = tmp.path().join("lock.json");
    setup_repo(&repo);
    fs::write(
        &dag_lock,
        r#"{"source":{"repository":"x/y.lock"},"nodes":[{"id":"x/y.lock#7","title":"Dot-lock","state":"open","status":"open","wave":0,"rank":1}],"edges":{"declared":[]}}"#,
    )
    .expect("write lock dag");

    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "lockc",
            "--dag-file",
            &dag_lock.to_string_lossy(),
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt.to_string_lossy(),
            "--json",
        ],
    );
    let cl = symphony_json(
        &repo,
        &[
            "claim-next",
            "--concert",
            "lockc",
            "--holder",
            "w1",
            "--json",
        ],
    );
    assert_eq!(
        cl.get("claim_ref").and_then(JsonValue::as_str),
        Some("refs/symphony/claims/q/x/y_2elock/7")
    );
    git_in(
        &repo,
        &["check-ref-format", "refs/symphony/claims/q/x/y_2elock/7"],
    );
    let wtl = PathBuf::from(cl.get("worktree").and_then(JsonValue::as_str).expect("wtl"));
    let brl = cl
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("brl")
        .to_owned();
    commit_file(&wtl, "lock7.txt", "ok\n", "implement x/y.lock#7");
    let _ = symphony_json(
        &repo,
        &[
            "merge-to-train",
            "--concert",
            "lockc",
            "--issue",
            "x/y.lock#7",
            "--branch",
            &brl,
            "--json",
        ],
    );
    assert!(!ref_exists(&repo, "refs/symphony/claims/q/x/y_2elock/7"));
}

#[test]
fn numeric_owner_repo_coexists_with_legacy_numeric_claim() {
    // Oracle: test/test_repo_scope_and_claims.sh test_issue2_ref_encoding_dot_lock_and_numeric_owner_namespace_safety
    let tmp = TempDir::new("ref-num-owner");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let dag_num = tmp.path().join("num.json");
    setup_repo(&repo);
    fs::write(
        &dag_num,
        r#"{"source":{"repository":"42/repo"},"nodes":[{"id":"42/repo#1","title":"Numeric owner","state":"open","status":"open","wave":0,"rank":1}],"edges":{"declared":[]}}"#,
    )
    .expect("write num dag");

    seed_json_ref(
        &repo,
        "refs/symphony/claims/42",
        r#"{"issue":"legacy/repo#42","issue_num":42,"concert_id":"legacy"}"#,
        "legacy 42",
    );
    let _ = symphony_json(
        &repo,
        &[
            "init",
            "--concert",
            "numc",
            "--dag-file",
            &dag_num.to_string_lossy(),
            "--allow-unadmitted-dag",
            "--worktrees",
            &wt.to_string_lossy(),
            "--json",
        ],
    );
    let cn = symphony_json(
        &repo,
        &[
            "claim-next",
            "--concert",
            "numc",
            "--holder",
            "w2",
            "--json",
        ],
    );
    assert_eq!(
        cn.get("claim_ref").and_then(JsonValue::as_str),
        Some("refs/symphony/claims/q/42/repo/1")
    );
    assert!(ref_exists(&repo, "refs/symphony/claims/42"));
    assert!(ref_exists(&repo, "refs/symphony/claims/q/42/repo/1"));
}

fn setup_two_clone_gpu_fixture(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let bare = dir.join("origin.git");
    let clone_a = dir.join("clone-a");
    let clone_b = dir.join("clone-b");
    let wt_a = dir.join("wt-a");
    let wt_b = dir.join("wt-b");
    let dag_a = dir.join("dag-a.json");
    let dag_b = dir.join("dag-b.json");
    let plan = dir.join("plan.jsonl");

    fs::create_dir_all(&bare).expect("bare dir");
    git_in(&bare, &["init", "--bare", "--quiet", "-b", "main"]);
    setup_repo(&clone_a);
    git_in(
        &clone_a,
        &["remote", "add", "origin", &bare.to_string_lossy()],
    );
    git_in(&clone_a, &["push", "--quiet", "-u", "origin", "main"]);
    let clone_out = Command::new("git")
        .args([
            "clone",
            "--quiet",
            &bare.to_string_lossy(),
            &clone_b.to_string_lossy(),
        ])
        .output()
        .expect("git clone");
    assert!(clone_out.status.success(), "clone failed");
    git_in(&clone_b, &["config", "user.name", "Symphony Test"]);
    git_in(
        &clone_b,
        &["config", "user.email", "symphony-test@example.invalid"],
    );

    fs::write(
        &dag_a,
        r#"{"_schema":{"id":"taskalisk.dag","version":"1.0.0"},"artifact_hash":"abababababababababababababababababababababababababababababababab","source":{"repository":"example/gpu","roots":[]},"nodes":[{"id":"example/gpu#1","title":"GPU 1","state":"open","status":"open","wave":0,"rank":1},{"id":"example/gpu#2","title":"GPU 2","state":"open","status":"open","wave":0,"rank":2}],"edges":{"declared":[],"reduced":[]},"frontier":["example/gpu#1","example/gpu#2"]}"#,
    )
    .expect("dag_a");
    fs::write(
        &dag_b,
        r#"{"_schema":{"id":"taskalisk.dag","version":"1.0.0"},"artifact_hash":"abababababababababababababababababababababababababababababababab","source":{"repository":"example/gpu","roots":[]},"nodes":[{"id":"example/gpu#1","title":"GPU 1","state":"open","status":"open","wave":0,"rank":2},{"id":"example/gpu#2","title":"GPU 2","state":"open","status":"open","wave":0,"rank":1}],"edges":{"declared":[],"reduced":[]},"frontier":["example/gpu#1","example/gpu#2"]}"#,
    )
    .expect("dag_b");
    fs::write(
        &plan,
        concat!(
            r#"{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","ok":true,"artifact_hash":"abababababababababababababababababababababababababababababababab"}"#,
            "\n",
            r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":1,"wave":0,"id":"example/gpu#1","status":"open","holds":["device/gpu"],"meters":[]}"#,
            "\n",
            r#"{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"rank":2,"wave":0,"id":"example/gpu#2","status":"open","holds":["device/gpu"],"meters":[]}"#,
            "\n",
            r#"{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}"#,
            "\n",
        ),
    )
    .expect("plan");

    let plan_s = plan.to_string_lossy().into_owned();
    let _ = symphony_json(
        &clone_a,
        &[
            "init",
            "--concert",
            "rgpu1",
            "--dag-file",
            &dag_a.to_string_lossy(),
            "--plan-file",
            &plan_s,
            "--worktrees",
            &wt_a.to_string_lossy(),
            "--remote",
            "origin",
            "--json",
        ],
    );
    let _ = symphony_json(
        &clone_b,
        &[
            "init",
            "--concert",
            "rgpu2",
            "--dag-file",
            &dag_b.to_string_lossy(),
            "--plan-file",
            &plan_s,
            "--worktrees",
            &wt_b.to_string_lossy(),
            "--remote",
            "origin",
            "--json",
        ],
    );
    (bare, clone_a, clone_b)
}

#[test]
fn remote_concurrent_resource_admission_and_mirror_pruning_across_two_clones() {
    // Oracle: test/test_multi_concert.sh test_remote_concurrent_resource_admission_and_mirror_pruning
    let tmp = TempDir::new("remote-adm");
    let (bare, clone_a, clone_b) = setup_two_clone_gpu_fixture(tmp.path());

    let first_clone_dir = clone_a.clone();
    let second_clone_dir = clone_b.clone();
    let t1 = thread::spawn(move || {
        symphony(
            &first_clone_dir,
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
    let t2 = thread::spawn(move || {
        symphony(
            &second_clone_dir,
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
    let out_a = t1.join().expect("thread a");
    let out_b = t2.join().expect("thread b");

    let wins = usize::from(out_a.status.success()) + usize::from(out_b.status.success());
    assert_eq!(
        wins, 1,
        "exactly one clone must win exclusive device/gpu across remote CAS"
    );

    let bare_refs = git_in(
        &bare,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/symphony/claims/",
        ],
    );
    let bare_count = String::from_utf8_lossy(&bare_refs.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    assert_eq!(bare_count, 1);

    let (win_clone, win_concert, win_out) = if out_a.status.success() {
        (&clone_a, "rgpu1", out_a)
    } else {
        (&clone_b, "rgpu2", out_b)
    };
    let win_json = parse_json(String::from_utf8_lossy(&win_out.stdout).trim()).expect("win json");
    let win_issue = win_json
        .get("issue")
        .and_then(JsonValue::as_str)
        .expect("issue")
        .to_owned();
    let win_wt = PathBuf::from(
        win_json
            .get("worktree")
            .and_then(JsonValue::as_str)
            .expect("wt"),
    );
    let win_br = win_json
        .get("branch")
        .and_then(JsonValue::as_str)
        .expect("br")
        .to_owned();
    let peer_issue = if win_issue == "example/gpu#1" {
        "example/gpu#2"
    } else {
        "example/gpu#1"
    };

    commit_file(&win_wt, "gpu.txt", "done\n", "finish gpu task");
    git_in(
        win_clone,
        &[
            "fetch",
            "--quiet",
            "--prune",
            "origin",
            "+refs/symphony/claims/*:refs/symphony/remote/origin/claims/*",
        ],
    );
    let merge_out = symphony_json(
        win_clone,
        &[
            "merge-to-train",
            "--concert",
            win_concert,
            "--issue",
            &win_issue,
            "--branch",
            &win_br,
            "--remote",
            "origin",
            "--json",
        ],
    );
    assert_eq!(
        merge_out.get("withheld_count").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert_eq!(
        array_ids(merge_out.get("newly_unlocked").expect("newly_unlocked")),
        vec![peer_issue.to_owned()]
    );
}

#[cfg(unix)]
#[test]
fn version_flag_and_symphony_symlink_work_without_jq_or_bash52_on_path() {
    // Oracle: git-stunts/symphony#24 acceptance — git-symphony and symphony --version
    // exit 0 with an empty PATH (no jq, no Bash >= 5.2).
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("no-jq-version");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    let installed = bin_dir.join("git-symphony");
    let alias = bin_dir.join("symphony");
    fs::copy(env!("CARGO_BIN_EXE_git-symphony"), &installed).expect("copy binary");
    symlink("git-symphony", &alias).expect("create symphony symlink");

    let expected = format!("{PROGRAM_NAME} {VERSION}\n");
    for exe in [&installed, &alias] {
        let out = Command::new(exe)
            .arg("--version")
            .env("PATH", "")
            .output()
            .expect("run --version with empty PATH");
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    }
}
