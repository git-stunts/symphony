//! Integration tests for [`symphony_cli::adapters::LockAdapter`] and [`symphony_cli::adapters::TaskaliskAdapter`].

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use symphony_cli::adapters::{
    EXIT_DOMAIN, EXIT_USAGE_OR_ENV, LockAdapter, LockConfig, LockError, LockRequest,
    TaskaliskAdapter, TaskaliskError, TaskaliskPlanRequest, UsageOrEnvError,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("symphony-cli-lt-{label}-{pid}-{id}"));
        fs::create_dir_all(&path).expect("temp dir");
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

fn init_git_repo(dir: &Path) {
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
    fs::write(dir.join("README.txt"), "lock-test\n").expect("write README");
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
            .args(["commit", "-qm", "init"])
            .status()
            .expect("git commit")
            .success()
    );
}

#[test]
fn lock_adapter_acquires_checks_and_releases_via_self_store() {
    // Oracle: issue #20 acceptance — LockAdapter acquires and releases via GIT_LOCKS_STORE=self.
    let tmp = TempDir::new("lock-basic");
    init_git_repo(tmp.path());

    let cfg = LockConfig::from_values(Some("30"), Some("0"), Some("worker-test"))
        .expect("valid lock config");
    let locks = LockAdapter::new(tmp.path(), cfg);
    locks
        .check_available()
        .expect("git-locks must be available");

    let key = "symphony/concerts/c1/state";
    assert!(locks.check_free(&[key]).expect("free before acquire"));

    let req = LockRequest {
        note: String::from("test acquire"),
        keys: vec![String::from(key)],
    };
    let guard = locks.acquire(&req).expect("acquire must succeed");
    assert!(guard.acquisition_id().is_some());
    assert!(guard.record_oid().is_some());
    assert!(!locks.check_free(&[key]).expect("held while guard live"));

    // Competing immediate acquire (wait=0) is refused with exit 1.
    let refused = locks
        .acquire(&req)
        .expect_err("second acquire must be refused");
    assert_eq!(refused.exit_code(), EXIT_DOMAIN);
    assert!(matches!(refused, LockError::Refused { .. }));

    // Release frees the lock cleanly.
    guard.release().expect("release must succeed");
    assert!(locks.check_free(&[key]).expect("free after release"));
}

#[test]
fn lock_adapter_with_lock_releases_on_closure_error_and_waits_for_contention() {
    // Oracle: RAII/scoped in-process locking releases cleanly and serializes concurrent callers.
    let tmp = TempDir::new("lock-contention");
    init_git_repo(tmp.path());

    let cfg_wait =
        LockConfig::from_values(Some("30"), Some("10"), Some("worker-wait")).expect("valid config");
    let locks = LockAdapter::new(tmp.path(), cfg_wait);
    let req = LockRequest {
        note: String::from("contention test"),
        keys: vec![String::from("symphony/claims/")],
    };

    // Closure error still releases the lock.
    let inner_res: Result<(), &str> = locks
        .with_lock(&req, |_guard| Err("boom"))
        .expect("lock acquire/release succeeds");
    assert_eq!(inner_res, Err("boom"));
    assert!(
        locks
            .check_free(&["symphony/claims/"])
            .expect("lock released after Err")
    );

    // Hold lock on main thread, spawn waiter using a thin wrapper over real git-locks that
    // records a witness only once a real claim refusal (exit 1) is observed, then release!
    let guard = locks.acquire(&req).expect("initial acquire");
    let witness_path = tmp.path().join("refusal.witness");
    let wrapper_bin = tmp.path().join("git-locks-witness");
    let real_locks = String::from_utf8_lossy(
        &Command::new("sh")
            .args(["-c", "command -v git-locks"])
            .output()
            .expect("find git-locks")
            .stdout,
    )
    .trim()
    .to_owned();
    let wrapper_script = format!(
        "#!/bin/sh\n'{}' \"$@\"\nrc=$?\nif [ \"$1\" = \"claim\" ] && [ \"$rc\" -eq 1 ]; then\n  : > '{}'\nfi\nexit \"$rc\"\n",
        real_locks,
        witness_path.display()
    );
    write_executable_script(&wrapper_bin, &wrapper_script);

    let (done_tx, done_rx) = mpsc::channel();
    let waiter_locks = LockAdapter::with_env(
        tmp.path(),
        LockConfig::from_values(Some("30"), Some("10"), Some("worker-wait")).expect("valid config"),
        wrapper_bin.as_os_str(),
        None,
    );
    let waiter_req = req.clone();

    let handle = thread::spawn(move || {
        let g2 = waiter_locks
            .acquire(&waiter_req)
            .expect("waiter should acquire after release");
        g2.release().expect("waiter release");
        done_tx.send(()).expect("signal done");
    });

    // Wait until a real refusal is witnessed before releasing the first guard.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !witness_path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for waiter to observe lock contention refusal"
        );
        thread::sleep(Duration::from_millis(10));
    }

    guard.release().expect("release first guard");
    done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("waiter completed within smoke-test budget");
    handle.join().expect("waiter thread joined");
    assert!(
        locks
            .check_free(&["symphony/claims/"])
            .expect("free at end")
    );
}

#[test]
fn lock_adapter_acquire_retries_after_deterministic_refusal() {
    // Oracle: PR #29 review — deterministic fake git-locks refuses claim #1 (exit 1) and grants #2 (exit 0).
    let tmp = TempDir::new("lock-det-retry");
    let attempts_file = tmp.path().join("attempts.log");
    let fake_locks = tmp.path().join("fake-git-locks");

    let script = format!(
        "#!/bin/sh\n\
         attempts='{attempts}'\n\
         if [ \"$1\" = \"claim\" ]; then\n\
           printf 'claim\\n' >> \"$attempts\"\n\
           count=$(wc -l < \"$attempts\" | tr -d ' ')\n\
           if [ \"$count\" -eq 1 ]; then\n\
             printf 'refused: held by another worker\\n' >&2\n\
             exit 1\n\
           fi\n\
           printf '{{\"event\":\"claimed\",\"acquisition\":\"acq-2\",\"record\":\"2222222222222222222222222222222222222222\"}}\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"release\" ]; then\n\
           printf 'release\\n' >> \"$attempts\"\n\
           exit 0\n\
         fi\n\
         exit 0\n",
        attempts = attempts_file.display()
    );
    write_executable_script(&fake_locks, &script);

    let cfg =
        LockConfig::from_values(Some("30"), Some("5"), Some("worker-det")).expect("valid config");
    let locks = LockAdapter::with_env(tmp.path(), cfg, fake_locks.as_os_str(), None);
    let req = LockRequest {
        note: String::from("deterministic retry"),
        keys: vec![String::from("symphony/claims/")],
    };

    let guard = locks.acquire(&req).expect("must succeed on second attempt");
    assert_eq!(guard.acquisition_id(), Some("acq-2"));
    guard.release().expect("release must succeed");

    let log = fs::read_to_string(&attempts_file).expect("read attempts log");
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines, vec!["claim", "claim", "release"]);
}

#[test]
fn lock_adapter_run_with_lock_executes_command_under_git_locks_with() {
    // Oracle: refs.sh symphony_with_lock delegates to git-locks with --job ... -- <cmd>.
    let tmp = TempDir::new("lock-with-cmd");
    init_git_repo(tmp.path());

    let cfg =
        LockConfig::from_values(Some("30"), Some("5"), Some("worker-cmd")).expect("valid config");
    let locks = LockAdapter::new(tmp.path(), cfg);
    let req = LockRequest {
        note: String::from("run true"),
        keys: vec![String::from("symphony/concerts/c1/dag")],
    };

    let status = locks
        .run_with_lock(
            &req,
            OsStr::new("sh"),
            &[OsString::from("-c"), OsString::from("exit 0")],
        )
        .expect("run_with_lock should succeed");
    assert!(status.success());
    assert!(
        locks
            .check_free(&["symphony/concerts/c1/dag"])
            .expect("lock released after command")
    );
}

#[test]
fn missing_git_locks_binary_fails_closed_with_exit_two() {
    // Oracle: issue #20 acceptance — absent git-locks fails closed with exit 2, never panics.
    let tmp = TempDir::new("missing-locks");
    let cfg = LockConfig::from_values(Some("30"), Some("0"), Some("worker")).expect("config");
    let locks = LockAdapter::with_env(tmp.path(), cfg, "git-locks", Some(OsString::from("")));

    let avail_err = locks
        .check_available()
        .expect_err("missing git-locks must fail");
    assert_eq!(avail_err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        avail_err,
        LockError::UsageOrEnv(UsageOrEnvError::MissingBinary { .. })
    ));

    let req = LockRequest {
        note: String::from("acquire missing"),
        keys: vec![String::from("symphony/claims/")],
    };
    let acq_err = locks
        .acquire(&req)
        .expect_err("acquire with missing git-locks must fail");
    assert_eq!(acq_err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        acq_err,
        LockError::UsageOrEnv(UsageOrEnvError::MissingBinary { .. })
    ));
}

#[test]
fn invalid_lock_config_and_empty_keys_fail_closed_with_exit_two() {
    // Oracle: common.sh validate_positive_int and refs.sh non-empty keys check exit 2.
    let zero_ttl =
        LockConfig::from_values(Some("0"), Some("5"), Some("w")).expect_err("zero TTL must fail");
    assert_eq!(zero_ttl.exit_code(), EXIT_USAGE_OR_ENV);

    let bad_wait = LockConfig::from_values(Some("30"), Some("abc"), Some("w"))
        .expect_err("non-numeric wait must fail");
    assert_eq!(bad_wait.exit_code(), EXIT_USAGE_OR_ENV);

    let tmp = TempDir::new("empty-keys");
    let cfg = LockConfig::from_values(Some("30"), Some("0"), Some("w")).expect("cfg");
    let locks = LockAdapter::new(tmp.path(), cfg);
    let empty_err = locks
        .acquire(&LockRequest {
            note: String::from("empty"),
            keys: Vec::new(),
        })
        .expect_err("empty keys must fail");
    assert_eq!(empty_err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        empty_err,
        LockError::UsageOrEnv(UsageOrEnvError::InvalidInput { .. })
    ));
}

fn write_executable_script(path: &Path, body: &str) {
    fs::write(path, body).expect("write script");
    let mut perms = fs::metadata(path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod +x");
}

#[test]
fn taskalisk_adapter_runs_plan_and_reads_dag_artifact_and_receipt() {
    // Oracle: graph.sh load_dag_from_taskalisk invokes `taskalisk plan --repo . [--root ...] [--sem-capacity ...]`.
    let tmp = TempDir::new("taskalisk-ok");
    let dag_path = tmp.path().join("dag.json");
    let receipt_path = tmp.path().join("receipt.jsonl");
    let args_log = tmp.path().join("args.log");
    let fake_bin = tmp.path().join("fake-taskalisk");

    let dag_content = r#"{"artifact_hash":"abc123","nodes":[],"edges":{"declared":[]}}"#;
    fs::write(&dag_path, dag_content).expect("write dag.json");
    fs::write(
        &receipt_path,
        "{\"_schema\":{\"id\":\"taskalisk.plan\"},\"ok\":true}\n",
    )
    .expect("write receipt");

    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '{{\"_schema\":{{\"id\":\"parley.run.bootstrap\",\"version\":\"1.1.1\"}},\"paths\":{{\"receipt\":\"{}\"}}}}\\n'\nprintf '{{\"_schema\":{{\"id\":\"taskalisk.plan\",\"version\":\"1.5.0\"}},\"ok\":true,\"artifact_hash\":\"abc123\"}}\\n'\nprintf '{{\"_schema\":{{\"id\":\"taskalisk.artifact\",\"version\":\"1.0.0\"}},\"kind\":\"graph\",\"path\":\"{}\"}}\\n'\n",
        args_log.display(),
        receipt_path.display(),
        dag_path.display()
    );
    write_executable_script(&fake_bin, &script);

    let adapter = TaskaliskAdapter::with_env(tmp.path(), &fake_bin, None);
    let mut caps = BTreeMap::new();
    caps.insert(String::from("gpu"), 2);
    caps.insert(String::from("db"), 1);

    let out = adapter
        .run_plan(&TaskaliskPlanRequest {
            roadmap: Some(String::from("org/repo#10")),
            sem_capacities: caps,
        })
        .expect("run_plan should succeed");

    assert_eq!(out.dag_json.trim(), dag_content);
    assert_eq!(out.graph_path, dag_path);
    assert_eq!(out.receipt_path, Some(receipt_path.clone()));
    assert_eq!(out.ndjson_lines.len(), 3);

    // Verify exact argument array order (BTreeMap guarantees db before gpu).
    let recorded_args = fs::read_to_string(&args_log).expect("read args.log");
    let lines: Vec<&str> = recorded_args.lines().collect();
    assert_eq!(
        lines,
        vec![
            "plan",
            "--repo",
            ".",
            "--root",
            "org/repo#10",
            "--sem-capacity",
            "db=1",
            "--sem-capacity",
            "gpu=2",
        ]
    );

    let receipt_lines = adapter
        .read_receipt_lines(&receipt_path)
        .expect("read receipt");
    assert_eq!(receipt_lines.len(), 1);
}

#[test]
fn taskalisk_adapter_rejects_not_ok_plan_and_missing_binary() {
    // Oracle: graph.sh refuses ok!=true with exit 1 and missing taskalisk with exit 2.
    let tmp = TempDir::new("taskalisk-fail");
    let fake_bin = tmp.path().join("fake-taskalisk-not-ok");
    write_executable_script(
        &fake_bin,
        "#!/bin/sh\nprintf '{\"_schema\":{\"id\":\"taskalisk.plan\"},\"ok\":false}\\n'\n",
    );

    let adapter = TaskaliskAdapter::with_env(tmp.path(), &fake_bin, None);
    let err = adapter
        .run_plan(&TaskaliskPlanRequest::default())
        .expect_err("ok=false plan must fail");
    assert_eq!(err.exit_code(), EXIT_DOMAIN);
    assert!(matches!(err, TaskaliskError::PlanNotOk { .. }));

    let missing_adapter =
        TaskaliskAdapter::with_env(tmp.path(), "taskalisk", Some(OsString::from("")));
    let missing_err = missing_adapter
        .run_plan(&TaskaliskPlanRequest::default())
        .expect_err("missing taskalisk must fail closed with exit 2");
    assert_eq!(missing_err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        missing_err,
        TaskaliskError::UsageOrEnv(UsageOrEnvError::MissingBinary { .. })
    ));
}
