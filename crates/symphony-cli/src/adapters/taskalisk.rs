//! `taskalisk plan` invocation adapter reading NDJSON output, `dag.json`, and receipt paths.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::error::{TaskaliskError, UsageOrEnvError};
use super::mini_json::{self, JsonValue};

const MISSING_TASKALISK_HINT: &str = "install taskalisk or pass --dag-file <path>";

/// Request parameters for invoking `taskalisk plan`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskaliskPlanRequest {
    /// Optional roadmap root issue selector passed via `--root`.
    pub roadmap: Option<String>,
    /// Semaphore capacities passed via `--sem-capacity <name>=<n>` in deterministic key order.
    pub sem_capacities: BTreeMap<String, u64>,
}

/// Output captured from a successful `taskalisk plan` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskaliskPlanOutput {
    /// Individual non-empty NDJSON lines emitted by `taskalisk plan`.
    pub ndjson_lines: Vec<String>,
    /// Raw contents of the `dag.json` graph artifact referenced by `taskalisk.artifact`.
    pub dag_json: String,
    /// Path to the `dag.json` artifact produced by `taskalisk plan`.
    pub graph_path: PathBuf,
    /// Optional Parley receipt `.jsonl` path from `parley.run.bootstrap`.
    pub receipt_path: Option<PathBuf>,
}

/// `taskalisk` CLI process adapter.
#[derive(Debug, Clone)]
pub struct TaskaliskAdapter {
    repo_dir: PathBuf,
    taskalisk_bin: OsString,
    path_env: Option<OsString>,
}

impl TaskaliskAdapter {
    /// Creates a `TaskaliskAdapter` executing in `repo_dir`.
    #[must_use]
    pub fn new(repo_dir: impl Into<PathBuf>) -> Self {
        Self::with_env(repo_dir, "taskalisk", None)
    }

    /// Creates a `TaskaliskAdapter` with an explicit binary name and optional `PATH` override.
    #[must_use]
    pub fn with_env(
        repo_dir: impl Into<PathBuf>,
        taskalisk_bin: impl Into<OsString>,
        path_env: Option<OsString>,
    ) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            taskalisk_bin: taskalisk_bin.into(),
            path_env,
        }
    }

    /// Returns the working directory bound to this adapter.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }

    /// Verifies that `taskalisk` is available on `PATH`, failing closed with exit 2 if absent.
    ///
    /// # Errors
    ///
    /// Returns [`TaskaliskError::UsageOrEnv`] when `taskalisk` is missing.
    pub fn check_available(&self) -> Result<(), TaskaliskError> {
        let mut cmd = Command::new(&self.taskalisk_bin);
        cmd.current_dir(&self.repo_dir)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(path_env) = &self.path_env {
            cmd.env("PATH", path_env);
        }
        let _ = cmd.output().map_err(map_spawn_error)?;
        Ok(())
    }

    /// Invokes `taskalisk plan`, validates `ok == true`, and loads `dag.json` + receipt path.
    ///
    /// # Errors
    ///
    /// Returns [`TaskaliskError`] when `taskalisk` is missing, fails, reports `ok != true`, or omits `dag.json`.
    pub fn run_plan(
        &self,
        request: &TaskaliskPlanRequest,
    ) -> Result<TaskaliskPlanOutput, TaskaliskError> {
        let mut args = vec![
            String::from("plan"),
            String::from("--repo"),
            String::from("."),
        ];
        if let Some(roadmap) = request.roadmap.as_deref().filter(|s| !s.is_empty()) {
            args.push(String::from("--root"));
            args.push(roadmap.to_owned());
        }
        for (name, cap) in &request.sem_capacities {
            args.push(String::from("--sem-capacity"));
            args.push(format!("{name}={cap}"));
        }

        let mut cmd = Command::new(&self.taskalisk_bin);
        cmd.current_dir(&self.repo_dir)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path_env) = &self.path_env {
            cmd.env("PATH", path_env);
        }

        let out = cmd.output().map_err(map_spawn_error)?;
        if !out.status.success() {
            return Err(TaskaliskError::PlanFailed {
                status: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }

        let stdout =
            String::from_utf8(out.stdout).map_err(|err| TaskaliskError::InvalidOutput {
                context: String::from("taskalisk plan stdout"),
                detail: err.to_string(),
            })?;
        parse_plan_stream(&stdout)
    }

    /// Reads non-empty NDJSON lines from a saved Taskalisk plan or Parley receipt file.
    ///
    /// # Errors
    ///
    /// Returns [`TaskaliskError::Io`] if the file cannot be read.
    pub fn read_receipt_lines(&self, path: &Path) -> Result<Vec<String>, TaskaliskError> {
        let raw = fs::read_to_string(path).map_err(|source| TaskaliskError::Io {
            context: format!("read receipt {}", path.display()),
            source,
        })?;
        Ok(raw
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }
}

fn map_spawn_error(err: io::Error) -> TaskaliskError {
    if err.kind() == io::ErrorKind::NotFound {
        TaskaliskError::UsageOrEnv(UsageOrEnvError::MissingBinary {
            binary: String::from("taskalisk"),
            hint: String::from(MISSING_TASKALISK_HINT),
        })
    } else {
        TaskaliskError::Io {
            context: String::from("spawn taskalisk"),
            source: err,
        }
    }
}

fn parse_plan_stream(stdout: &str) -> Result<TaskaliskPlanOutput, TaskaliskError> {
    let mut ndjson_lines = Vec::new();
    let mut plan_ok: Option<bool> = None;
    let mut graph_path: Option<PathBuf> = None;
    let mut receipt_path: Option<PathBuf> = None;

    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = mini_json::parse(trimmed).map_err(|detail| TaskaliskError::InvalidOutput {
            context: String::from("taskalisk plan ndjson"),
            detail,
        })?;
        ndjson_lines.push(trimmed.to_owned());

        let schema_id = parsed
            .get("_schema")
            .and_then(|s| s.get("id"))
            .and_then(JsonValue::as_str);

        match schema_id {
            Some("taskalisk.plan") if plan_ok.is_none() => {
                plan_ok = Some(parsed.get("ok").and_then(JsonValue::as_bool) == Some(true));
            }
            Some("taskalisk.artifact")
                if graph_path.is_none()
                    && parsed.get("kind").and_then(JsonValue::as_str) == Some("graph") =>
            {
                if let Some(p) = parsed
                    .get("path")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                {
                    graph_path = Some(PathBuf::from(p));
                }
            }
            Some("parley.run.bootstrap") if receipt_path.is_none() => {
                if let Some(p) = parsed
                    .get("paths")
                    .and_then(|paths| paths.get("receipt"))
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                {
                    receipt_path = Some(PathBuf::from(p));
                }
            }
            _ => {}
        }
    }

    match plan_ok {
        Some(true) => {}
        Some(false) => {
            return Err(TaskaliskError::PlanNotOk {
                status: String::from("not_ok"),
            });
        }
        None => {
            return Err(TaskaliskError::PlanNotOk {
                status: String::from("missing"),
            });
        }
    }

    let graph_path = graph_path.ok_or_else(|| TaskaliskError::MissingArtifact {
        kind: String::from("graph"),
    })?;
    let dag_json =
        fs::read_to_string(&graph_path).map_err(|_| TaskaliskError::MissingArtifact {
            kind: String::from("graph"),
        })?;

    Ok(TaskaliskPlanOutput {
        ndjson_lines,
        dag_json,
        graph_path,
        receipt_path,
    })
}
