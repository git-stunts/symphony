//! `git-locks` serialization adapter using `GIT_LOCKS_STORE=self`.

use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::error::{LockError, UsageOrEnvError};
use super::git::GitEnvOverrides;
use super::mini_json::{self, JsonValue};

const DEFAULT_LOCK_TTL: u64 = 60;
const DEFAULT_LOCK_WAIT: u64 = 30;
const MAX_LOCK_SECONDS: u64 = 999_999_999;
const RETRY_SLEEP_MS: u64 = 50;
const MISSING_LOCKS_HINT: &str = "install git-locks from https://github.com/git-stunts/locks (make install) and ensure git-locks is on PATH";

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

/// Configuration parsed from `SYMPHONY_LOCK_TTL`, `SYMPHONY_LOCK_WAIT`, and `SYMPHONY_HOLDER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockConfig {
    /// Lock TTL in seconds (must be positive).
    pub ttl_seconds: u64,
    /// Maximum wait time in seconds when retrying lock contention.
    pub wait_seconds: u64,
    /// Holder identifier recorded in `git-locks`.
    pub holder: String,
}

impl LockConfig {
    /// Parses lock configuration from environment variables with Bash-parity defaults.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::UsageOrEnv`] when `SYMPHONY_LOCK_TTL` or `SYMPHONY_LOCK_WAIT` is invalid.
    pub fn from_env() -> Result<Self, LockError> {
        let ttl = env::var("SYMPHONY_LOCK_TTL").ok();
        let wait = env::var("SYMPHONY_LOCK_WAIT").ok();
        let holder = env::var("SYMPHONY_HOLDER")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| env::var("USER").ok().filter(|v| !v.is_empty()));
        Self::from_values(ttl.as_deref(), wait.as_deref(), holder.as_deref())
    }

    /// Parses lock configuration from explicit optional string values.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::UsageOrEnv`] when TTL or wait values are invalid.
    pub fn from_values(
        ttl_raw: Option<&str>,
        wait_raw: Option<&str>,
        holder_raw: Option<&str>,
    ) -> Result<Self, LockError> {
        let ttl_seconds = match ttl_raw.filter(|v| !v.is_empty()) {
            Some(raw) => parse_bounded_int("SYMPHONY_LOCK_TTL", raw, 1, MAX_LOCK_SECONDS)?,
            None => DEFAULT_LOCK_TTL,
        };
        let wait_seconds = match wait_raw.filter(|v| !v.is_empty()) {
            Some(raw) => parse_bounded_int("SYMPHONY_LOCK_WAIT", raw, 0, MAX_LOCK_SECONDS)?,
            None => DEFAULT_LOCK_WAIT,
        };
        let holder = holder_raw
            .filter(|v| !v.is_empty())
            .unwrap_or("worker")
            .to_owned();

        Ok(Self {
            ttl_seconds,
            wait_seconds,
            holder,
        })
    }
}

/// Request describing a set of lock keys to acquire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockRequest {
    /// Human-readable reason attached via `--note`.
    pub note: String,
    /// Lock path keys (for example `.git/`, `symphony/claims/`).
    pub keys: Vec<String>,
}

/// Active lock acquisition guard that releases cleanly on [`Self::release`] or `Drop`.
#[derive(Debug)]
pub struct LockGuard {
    repo_dir: PathBuf,
    locks_bin: OsString,
    path_env: Option<OsString>,
    git_env: GitEnvOverrides,
    job_id: String,
    acquisition_id: Option<String>,
    record_oid: Option<String>,
    released: bool,
}

impl LockGuard {
    /// Returns the job identifier associated with this acquisition.
    #[must_use]
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    /// Returns the `git-locks` acquisition identifier if reported.
    #[must_use]
    pub fn acquisition_id(&self) -> Option<&str> {
        self.acquisition_id.as_deref()
    }

    /// Returns the `git-locks` record OID if reported.
    #[must_use]
    pub fn record_oid(&self) -> Option<&str> {
        self.record_oid.as_deref()
    }

    /// Explicitly releases the held lock keys.
    ///
    /// # Errors
    ///
    /// Returns [`LockError`] if `git-locks release` fails.
    pub fn release(mut self) -> Result<(), LockError> {
        self.released = true;
        self.release_inner()
    }

    fn release_inner(&self) -> Result<(), LockError> {
        let mut args = vec![
            String::from("release"),
            String::from("--job"),
            self.job_id.clone(),
        ];
        if let Some(acq) = &self.acquisition_id {
            args.push(String::from("--acquisition"));
            args.push(acq.clone());
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run_locks_cmd(
            &self.locks_bin,
            self.path_env.as_deref(),
            &self.git_env,
            &self.repo_dir,
            &arg_refs,
        )?;
        match out.status.code() {
            Some(0) => Ok(()),
            Some(2) => Err(LockError::UsageOrEnv(UsageOrEnvError::StoreError {
                program: String::from("git-locks"),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })),
            status => Err(LockError::CommandFailed {
                status,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
        }
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ = self.release_inner();
        }
    }
}

/// `git-locks` CLI adapter enforcing `GIT_LOCKS_STORE=self` and fail-closed exit 2 checks.
#[derive(Debug, Clone)]
pub struct LockAdapter {
    repo_dir: PathBuf,
    config: LockConfig,
    locks_bin: OsString,
    path_env: Option<OsString>,
    git_env: GitEnvOverrides,
}

impl LockAdapter {
    /// Creates a `LockAdapter` targeting `repo_dir` with `config`.
    #[must_use]
    pub fn new(repo_dir: impl Into<PathBuf>, config: LockConfig) -> Self {
        Self::with_env(repo_dir, config, "git-locks", None)
    }

    /// Creates a `LockAdapter` with an explicit binary name and optional `PATH` override.
    #[must_use]
    pub fn with_env(
        repo_dir: impl Into<PathBuf>,
        config: LockConfig,
        locks_bin: impl Into<OsString>,
        path_env: Option<OsString>,
    ) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            config,
            locks_bin: locks_bin.into(),
            path_env,
            git_env: GitEnvOverrides::default(),
        }
    }

    /// Attaches resolved `GIT_*` environment overrides forwarded to all `git-locks` child
    /// processes (including lock release).
    #[must_use]
    pub fn with_git_env(mut self, git_env: GitEnvOverrides) -> Self {
        self.git_env = git_env;
        self
    }

    /// Returns the repository directory bound to this adapter.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }

    /// Returns the lock configuration.
    #[must_use]
    pub const fn config(&self) -> &LockConfig {
        &self.config
    }

    /// Verifies that `git-locks` is available on `PATH`, failing closed with exit 2 if absent.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::UsageOrEnv`] when `git-locks` cannot be found.
    pub fn check_available(&self) -> Result<(), LockError> {
        let out = run_locks_cmd(
            &self.locks_bin,
            self.path_env.as_deref(),
            &self.git_env,
            &self.repo_dir,
            &["version"],
        )?;
        if out.status.success() {
            Ok(())
        } else {
            Err(LockError::UsageOrEnv(UsageOrEnvError::StoreError {
                program: String::from("git-locks"),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }))
        }
    }

    /// Checks whether all `keys` are currently free (`Ok(true)`) or any is held (`Ok(false)`).
    ///
    /// # Errors
    ///
    /// Returns [`LockError::UsageOrEnv`] on missing binary, empty keys, or store error.
    pub fn check_free(&self, keys: &[&str]) -> Result<bool, LockError> {
        if keys.is_empty() {
            return Err(LockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
                name: String::from("lock keys"),
                reason: String::from("at least one lock key is required"),
            }));
        }
        let mut args = vec!["check"];
        args.extend_from_slice(keys);
        let out = run_locks_cmd(
            &self.locks_bin,
            self.path_env.as_deref(),
            &self.git_env,
            &self.repo_dir,
            &args,
        )?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            Some(2) => Err(LockError::UsageOrEnv(UsageOrEnvError::StoreError {
                program: String::from("git-locks"),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })),
            status => Err(LockError::CommandFailed {
                status,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
        }
    }

    /// Acquires `request.keys` via `git-locks claim`, retrying up to `config.wait_seconds`.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::Refused`] on contention timeout or [`LockError::UsageOrEnv`] on missing binary/invalid input.
    pub fn acquire(&self, request: &LockRequest) -> Result<LockGuard, LockError> {
        self.acquire_with(request, &mut SystemWait(Instant::now()))
    }

    /// Acquires locks using the supplied monotonic scheduler.
    ///
    /// # Errors
    ///
    /// As in [`Self::acquire`]. An interrupted wait returns [`LockError::Io`].
    pub fn acquire_with(
        &self,
        request: &LockRequest,
        scheduler: &mut impl LockWait,
    ) -> Result<LockGuard, LockError> {
        validate_lock_keys(&request.keys)?;
        let ttl = self.config.ttl_seconds.to_string();
        retry_claim(
            scheduler,
            Duration::from_secs(self.config.wait_seconds),
            || self.claim_once(request, &ttl),
        )
    }

    fn claim_once(&self, request: &LockRequest, ttl_str: &str) -> Result<LockGuard, LockError> {
        let job_id = next_job_id();
        let mut args = vec![
            String::from("claim"),
            String::from("--job"),
            job_id.clone(),
            String::from("--holder"),
            self.config.holder.clone(),
            String::from("--ttl"),
            ttl_str.to_owned(),
            String::from("--note"),
            request.note.clone(),
        ];
        args.extend(request.keys.iter().cloned());
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();

        let out = run_locks_cmd(
            &self.locks_bin,
            self.path_env.as_deref(),
            &self.git_env,
            &self.repo_dir,
            &arg_refs,
        )?;

        match out.status.code() {
            Some(0) => {
                let (acquisition_id, record_oid) = parse_claim_receipt(&out.stdout)?;
                Ok(LockGuard {
                    repo_dir: self.repo_dir.clone(),
                    locks_bin: self.locks_bin.clone(),
                    path_env: self.path_env.clone(),
                    git_env: self.git_env.clone(),
                    job_id,
                    acquisition_id,
                    record_oid,
                    released: false,
                })
            }
            Some(1) => Err(LockError::Refused {
                keys: request.keys.clone(),
                status: Some(1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
            Some(2) => Err(LockError::UsageOrEnv(UsageOrEnvError::StoreError {
                program: String::from("git-locks"),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })),
            status => Err(LockError::CommandFailed {
                status,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
        }
    }

    /// Acquires locks, executes `action` in-process, and explicitly releases the lock guard.
    ///
    /// # Errors
    ///
    /// Returns [`LockError`] if lock acquisition or release fails.
    pub fn with_lock<T, E, F>(
        &self,
        request: &LockRequest,
        action: F,
    ) -> Result<Result<T, E>, LockError>
    where
        F: FnOnce(&LockGuard) -> Result<T, E>,
    {
        let guard = self.acquire(request)?;
        let outcome = action(&guard);
        guard.release()?;
        Ok(outcome)
    }

    /// Executes an external command wrapped in `git-locks with` with `GIT_LOCKS_STORE=self`.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::UsageOrEnv`] when `git-locks` is absent or arguments are invalid.
    pub fn run_with_lock(
        &self,
        request: &LockRequest,
        program: &OsStr,
        args: &[OsString],
    ) -> Result<ExitStatus, LockError> {
        validate_lock_keys(&request.keys)?;
        let job_id = next_job_id();
        let ttl_str = self.config.ttl_seconds.to_string();
        let wait_str = self.config.wait_seconds.to_string();

        let mut cmd = Command::new(&self.locks_bin);
        cmd.current_dir(&self.repo_dir)
            .env("GIT_LOCKS_STORE", "self")
            .args([
                "with",
                "--job",
                &job_id,
                "--holder",
                &self.config.holder,
                "--ttl",
                &ttl_str,
                "--wait",
                &wait_str,
                "--note",
                &request.note,
            ]);
        for key in &request.keys {
            cmd.arg(key);
        }
        cmd.arg("--").arg(program).args(args);
        if let Some(path_env) = &self.path_env {
            cmd.env("PATH", path_env);
        }
        self.git_env.apply(&mut cmd);
        cmd.status().map_err(map_spawn_error)
    }
}

fn validate_lock_keys(keys: &[String]) -> Result<(), LockError> {
    if keys.is_empty() {
        return Err(LockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
            name: String::from("lock keys"),
            reason: String::from("symphony lock called without lock keys"),
        }));
    }
    Ok(())
}

fn parse_bounded_int(name: &str, raw: &str, min: u64, max: u64) -> Result<u64, LockError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
            name: name.to_owned(),
            reason: format!("expected integer in {min}..={max}, got '{raw}'"),
        }));
    }
    let value = raw.parse::<u64>().map_err(|_| {
        LockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
            name: name.to_owned(),
            reason: format!("integer out of range: '{raw}'"),
        })
    })?;
    if value < min || value > max {
        return Err(LockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
            name: name.to_owned(),
            reason: format!("expected integer in {min}..={max}, got {value}"),
        }));
    }
    Ok(value)
}

fn next_job_id() -> String {
    let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("symphony-{}-{seq}", std::process::id())
}

fn run_locks_cmd(
    bin: &OsStr,
    path_env: Option<&OsStr>,
    git_env: &GitEnvOverrides,
    repo_dir: &Path,
    args: &[&str],
) -> Result<Output, LockError> {
    let mut cmd = Command::new(bin);
    cmd.current_dir(repo_dir)
        .env("GIT_LOCKS_STORE", "self")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = path_env {
        cmd.env("PATH", path);
    }
    git_env.apply(&mut cmd);
    cmd.output().map_err(map_spawn_error)
}

fn map_spawn_error(err: io::Error) -> LockError {
    if err.kind() == io::ErrorKind::NotFound {
        LockError::UsageOrEnv(UsageOrEnvError::MissingBinary {
            binary: String::from("git-locks"),
            hint: String::from(MISSING_LOCKS_HINT),
        })
    } else {
        LockError::Io {
            context: String::from("spawn git-locks"),
            source: err,
        }
    }
}

fn parse_claim_receipt(stdout: &[u8]) -> Result<(Option<String>, Option<String>), LockError> {
    let text = std::str::from_utf8(stdout).map_err(|err| LockError::InvalidOutput {
        context: String::from("git-locks claim"),
        detail: err.to_string(),
    })?;
    let mut acquisition = None;
    let mut record = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = mini_json::parse(trimmed).map_err(|detail| LockError::InvalidOutput {
            context: String::from("git-locks claim json"),
            detail,
        })?;
        if parsed.get("event").and_then(JsonValue::as_str) == Some("claimed") {
            acquisition = parsed
                .get("acquisition")
                .and_then(JsonValue::as_str)
                .map(str::to_owned);
            record = parsed
                .get("record")
                .and_then(JsonValue::as_str)
                .map(str::to_owned);
        }
    }
    Ok((acquisition, record))
}

/// Monotonic time and interruptible wakeups for lock acquisition.
pub trait LockWait {
    /// Elapsed time from a fixed origin, independent of wall-clock changes.
    fn now(&self) -> Duration;

    /// Wait up to the requested interval, allowing early wakeups.
    /// Repeated waits must eventually advance monotonic time or return an
    /// error. An individual wake may occur in the same clock tick.
    ///
    /// # Errors
    ///
    /// Return [`io::ErrorKind::Interrupted`] to cancel before the next attempt.
    fn wait(&mut self, duration: Duration) -> io::Result<()>;
}

struct SystemWait(Instant);

impl LockWait for SystemWait {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn wait(&mut self, duration: Duration) -> io::Result<()> {
        thread::sleep(duration);
        Ok(())
    }
}

fn retry_claim<T>(
    scheduler: &mut impl LockWait,
    timeout: Duration,
    mut claim: impl FnMut() -> Result<T, LockError>,
) -> Result<T, LockError> {
    let start = scheduler.now();
    loop {
        let refusal = match claim() {
            Err(err @ LockError::Refused { .. }) => err,
            result => return result,
        };
        let remaining = timeout.saturating_sub(scheduler.now().saturating_sub(start));
        if remaining.is_zero() {
            return Err(refusal);
        }
        scheduler
            .wait(remaining.min(Duration::from_millis(RETRY_SLEEP_MS)))
            .map_err(|source| LockError::Io {
                context: String::from("waiting to retry git-locks claim"),
                source,
            })?;
        // A wake may arrive late. Never start a retry at or beyond the deadline.
        if scheduler.now().saturating_sub(start) >= timeout {
            return Err(refusal);
        }
    }
}

#[cfg(test)]
mod retry_tests;
