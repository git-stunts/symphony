//! Worker execution commands: `claim-next`, `merge-to-train`, `park`, `unpark`, and `reclaim`.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use symphony_core::error::{CoreError, DomainError};
use symphony_core::graph::{
    ClaimViolation, ClaimViolationRule, FrontierContext, InadmissibleQuery,
    compute_frontier_details, explain_inadmissible,
};
use symphony_core::json::{JsonObject, JsonValue, parse_json};
use symphony_core::metadata::PROGRAM_NAME;
use symphony_core::model::{
    AdmissionLedger, ClaimPayload, ConcertId, ConcertState, DagContainer, DiscoveriesContainer,
    DiscoveryKind, IssueId, IssueSelector, Oid, PendingMergeIntent, TrainLimits,
    normalize_issue_key,
};
use symphony_core::state::{
    ClaimNextInput, MergeToTrainInput, ParkInput, ReclaimInput, TrainDiffSummary, UnparkInput,
    VerifiedTipEvidence, apply_merge_to_train, apply_park, apply_reclaim, apply_unpark,
    build_claim_transition, parse_numstat_z, parse_positive_train_limit, plan_claim_next,
    resolve_issue_selector, summarize_cumulative_diff, train_caps_reached,
    validate_board_preconditions, validate_train_limits, validate_verified_tip,
};

use crate::adapters::{
    ClockAdapter, ClockError, EXIT_DOMAIN, EXIT_USAGE_OR_ENV, GitAdapter, GitEnvOverrides,
    GitError, LockAdapter, LockConfig, LockError, LockRequest, RemoteCasUpdate, WorktreeAddSpec,
    WorktreeRemoveMode,
};

const EXIT_OK: u8 = 0;
const MAX_EVIDENCE_BYTES: u64 = 16_384;
const MAX_VERIFY_OUTPUT_CHARS: usize = 4_096;
const REMOTE_CLAIM_MAX_ATTEMPTS: usize = 10;
const REMOTE_ADMISSION_RELEASE_ATTEMPTS: usize = 5;
const ADMISSION_REF: &str = "refs/symphony/admission";

const CLAIM_NEXT_USAGE: &str = "usage: git symphony claim-next --concert <id> [--issue <owner/repo#N|N>] [--holder <id>] [--remote <name>] [--json]\n";
const MERGE_TO_TRAIN_USAGE: &str = "\
usage: git symphony merge-to-train --concert <id> --issue <owner/repo#N|N> [--branch <branch>] [--remote <name>] [--train-max <n>] [--json]
  Note: --train-max <n> (or SYMPHONY_TRAIN_MAX) may only tighten, never bypass, the concert's persisted train_limits.max_issues cap.
  Refuses with exit 1 (reason: wave_boundary) if any direct or transitive prerequisite is already
  boarded on the active train; run 'git symphony flip-train --concert <id>' before boarding the next wave.
";
const PARK_USAGE: &str = "usage: git symphony park --concert <id> --issue <owner/repo#N|N> --kind <failed|missing-edge|new-task|blocked> --reason <text> [--evidence <file>] [--remote <name>] [--json]\n";
const UNPARK_USAGE: &str = "usage: git symphony unpark --concert <id> --issue <owner/repo#N|N> [--reason <text>] [--json]\n";
const RECLAIM_USAGE: &str = "usage: git symphony reclaim --concert <id> --issue <owner/repo#N|N> [--reason <text>] [--remote <name>] [--force] [--json]\n";

/// Structured CLI error carrying its exact exit code and already-formatted message lines.
struct CmdError {
    exit_code: u8,
    message: String,
    already_prefixed: bool,
}

impl CmdError {
    fn domain(msg: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_DOMAIN,
            message: msg.into(),
            already_prefixed: false,
        }
    }

    fn usage(msg: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_USAGE_OR_ENV,
            message: msg.into(),
            already_prefixed: false,
        }
    }

    fn domain_raw(msg: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_DOMAIN,
            message: msg.into(),
            already_prefixed: true,
        }
    }

    fn write_to(&self, stderr: &mut dyn Write) {
        if self.already_prefixed {
            let _ = write!(stderr, "{}", self.message);
            if !self.message.ends_with('\n') {
                let _ = writeln!(stderr);
            }
        } else {
            let _ = writeln!(stderr, "{PROGRAM_NAME}: {}", self.message);
        }
    }
}

impl From<CoreError> for CmdError {
    fn from(err: CoreError) -> Self {
        let code = match err.exit_code() {
            symphony_core::error::ExitCode::Domain => EXIT_DOMAIN,
            symphony_core::error::ExitCode::Usage => EXIT_USAGE_OR_ENV,
        };
        Self {
            exit_code: code,
            message: err.to_string(),
            already_prefixed: false,
        }
    }
}

impl From<symphony_core::error::UsageError> for CmdError {
    fn from(err: symphony_core::error::UsageError) -> Self {
        Self::usage(err.to_string())
    }
}

impl From<DomainError> for CmdError {
    fn from(err: DomainError) -> Self {
        Self::domain(err.to_string())
    }
}

impl From<GitError> for CmdError {
    fn from(err: GitError) -> Self {
        Self {
            exit_code: err.exit_code(),
            message: err.to_string(),
            already_prefixed: false,
        }
    }
}

impl From<LockError> for CmdError {
    fn from(err: LockError) -> Self {
        Self {
            exit_code: err.exit_code(),
            message: err.to_string(),
            already_prefixed: false,
        }
    }
}

impl From<ClockError> for CmdError {
    fn from(err: ClockError) -> Self {
        Self {
            exit_code: err.exit_code(),
            message: err.to_string(),
            already_prefixed: false,
        }
    }
}

/// Runtime adapters initialized for a worker command invocation.
struct WorkerRuntime {
    clock: ClockAdapter,
    git: GitAdapter,
    locks: LockAdapter,
}

impl WorkerRuntime {
    fn init(cwd: &Path) -> Result<Self, CmdError> {
        let clock = ClockAdapter::from_env()?;
        let git = GitAdapter::discover(cwd, clock.clone())?;
        let lock_cfg = LockConfig::from_env()?;
        let locks = LockAdapter::new(cwd, lock_cfg);
        locks.check_available()?;
        Ok(Self { clock, git, locks })
    }

    /// Initializes the runtime bound to the stable main repository root (or common git dir
    /// for a bare repo) and moves the process cwd there before taking `git-locks`.
    ///
    /// Commands that delete worktrees (`merge-to-train`, `reclaim`) use this so child `git`
    /// and `git-locks` invocations never fail after removing the caller's worktree.
    fn init_stable(cwd: &Path) -> Result<Self, CmdError> {
        let clock = ClockAdapter::from_env()?;
        let git = GitAdapter::discover(cwd, clock.clone())?.into_stable_root()?;
        let stable_root = git.repo_dir().to_path_buf();
        env::set_current_dir(&stable_root).map_err(|err| {
            CmdError::domain(format!(
                "cannot enter repository root {}: {err}",
                stable_root.display()
            ))
        })?;
        let lock_cfg = LockConfig::from_env()?;
        let locks = LockAdapter::new(&stable_root, lock_cfg).with_git_env(git.git_env().clone());
        locks.check_available()?;
        Ok(Self { clock, git, locks })
    }
}

/// Dispatches `claim-next` and returns the CLI exit code (`0`, `1`, or `2`).
pub fn cmd_claim_next(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    run_entry(stderr, |_| {
        let Some(opts) = parse_claim_next_args(args, stdout)? else {
            return Ok(());
        };
        let cwd = current_working_dir()?;
        let rt = WorkerRuntime::init(&cwd)?;
        let req = LockRequest {
            note: format!("claim-next concert {}", opts.concert_id),
            keys: vec![
                String::from(".git/"),
                String::from("symphony/claims/"),
                format!("symphony/concerts/{}/state", opts.concert_id),
            ],
        };
        rt.locks
            .with_lock(&req, |_| locked_claim_next(&rt, &opts, stdout))?
    })
}

/// Dispatches `merge-to-train` and returns the CLI exit code (`0`, `1`, or `2`).
pub fn cmd_merge_to_train(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    run_entry(stderr, |err_out| {
        let Some(opts) = parse_merge_to_train_args(args, stdout)? else {
            return Ok(());
        };
        let cwd = current_working_dir()?;
        let rt = WorkerRuntime::init_stable(&cwd)?;
        let verified = pre_boarding_verify(&rt, &opts, stdout)?;
        let req = LockRequest {
            note: format!("merge-to-train {} {}", opts.concert_id, opts.issue_raw),
            keys: vec![
                String::from(".git/"),
                String::from("symphony/claims/"),
                format!("symphony/concerts/{}/state", opts.concert_id),
            ],
        };
        rt.locks.with_lock(&req, |_| {
            locked_merge_to_train(&rt, &opts, verified.as_ref(), stdout, err_out)
        })?
    })
}

/// Dispatches `park` and returns the CLI exit code (`0`, `1`, or `2`).
pub fn cmd_park(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    run_entry(stderr, |err_out| {
        let Some(opts) = parse_park_args(args, stdout)? else {
            return Ok(());
        };
        let cwd = current_working_dir()?;
        let rt = WorkerRuntime::init(&cwd)?;
        let req = LockRequest {
            note: format!("park {} {}", opts.concert_id, opts.issue_raw),
            keys: vec![
                String::from(".git/"),
                String::from("symphony/claims/"),
                format!("symphony/concerts/{}/state", opts.concert_id),
                format!("symphony/concerts/{}/discoveries", opts.concert_id),
            ],
        };
        rt.locks
            .with_lock(&req, |_| locked_park(&rt, &opts, stdout, err_out))?
    })
}

/// Dispatches `unpark` and returns the CLI exit code (`0`, `1`, or `2`).
pub fn cmd_unpark(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    run_entry(stderr, |_| {
        let Some(opts) = parse_unpark_args(args, stdout)? else {
            return Ok(());
        };
        let cwd = current_working_dir()?;
        let rt = WorkerRuntime::init(&cwd)?;
        let req = LockRequest {
            note: format!("unpark {} {}", opts.concert_id, opts.issue_raw),
            keys: vec![format!("symphony/concerts/{}/state", opts.concert_id)],
        };
        rt.locks
            .with_lock(&req, |_| locked_unpark(&rt, &opts, stdout))?
    })
}

/// Dispatches `reclaim` (alias `unclaim`) and returns the CLI exit code (`0`, `1`, or `2`).
pub fn cmd_reclaim(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    run_entry(stderr, |err_out| {
        let Some(opts) = parse_reclaim_args(args, stdout)? else {
            return Ok(());
        };
        let cwd = current_working_dir()?;
        let rt = WorkerRuntime::init_stable(&cwd)?;
        let req = LockRequest {
            note: format!("reclaim {} {}", opts.concert_id, opts.issue_raw),
            keys: vec![
                String::from(".git/"),
                String::from("symphony/claims/"),
                format!("symphony/concerts/{}/state", opts.concert_id),
            ],
        };
        rt.locks
            .with_lock(&req, |_| locked_reclaim(&rt, &opts, stdout, err_out))?
    })
}

fn run_entry<F>(stderr: &mut dyn Write, f: F) -> u8
where
    F: FnOnce(&mut dyn Write) -> Result<(), CmdError>,
{
    match f(stderr) {
        Ok(()) => EXIT_OK,
        Err(err) => {
            err.write_to(stderr);
            err.exit_code
        }
    }
}

fn current_working_dir() -> Result<PathBuf, CmdError> {
    env::current_dir().map_err(|err| CmdError::domain(format!("cannot determine cwd: {err}")))
}

fn write_out(stdout: &mut dyn Write, text: &str) -> Result<(), CmdError> {
    stdout
        .write_all(text.as_bytes())
        .map_err(|err| CmdError::domain(format!("failed writing stdout: {err}")))
}

fn require_arg_value<'a>(args: &'a [String], idx: usize, opt: &str) -> Result<&'a str, CmdError> {
    args.get(idx.saturating_add(1))
        .map(String::as_str)
        .ok_or_else(|| CmdError::usage(format!("option {opt} requires a value")))
}

fn non_empty_opt(val: Option<String>) -> Option<String> {
    val.filter(|s| !s.is_empty())
}

fn default_claim_holder() -> String {
    if let Ok(holder) = env::var("SYMPHONY_HOLDER")
        && !holder.is_empty()
    {
        return holder;
    }
    let user = env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| String::from("worker"));
    format!("{user}-{}", std::process::id())
}

// ============================================================================
// Option parsers
// ============================================================================

struct ClaimNextOpts {
    concert_id: ConcertId,
    issue_selector: Option<IssueSelector>,
    holder: String,
    remote: Option<String>,
    json_out: bool,
}

fn parse_claim_next_args(
    args: &[String],
    stdout: &mut dyn Write,
) -> Result<Option<ClaimNextOpts>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut issue_selector: Option<IssueSelector> = None;
    let mut holder: Option<String> = None;
    let mut remote: Option<String> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => {
                concert_raw = Some(require_arg_value(args, idx, "--concert")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--issue" => {
                // Validate immediately so an empty or malformed value is always a usage error
                // (exit 2), never a fallback to claiming the top-ranked task.
                let val = require_arg_value(args, idx, "--issue")?;
                issue_selector = Some(IssueSelector::parse(val)?);
                idx = idx.saturating_add(2);
            }
            "--holder" => {
                holder = Some(require_arg_value(args, idx, "--holder")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--remote" => {
                remote = Some(require_arg_value(args, idx, "--remote")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => {
                write_out(stdout, CLAIM_NEXT_USAGE)?;
                return Ok(None);
            }
            other => {
                return Err(CmdError::usage(format!(
                    "claim-next: unknown option: {other}"
                )));
            }
        }
    }

    let concert_str = non_empty_opt(concert_raw)
        .ok_or_else(|| CmdError::usage("claim-next: --concert is required"))?;
    let concert_id = ConcertId::parse(&concert_str)?;
    let holder = non_empty_opt(holder).unwrap_or_else(default_claim_holder);
    let remote = non_empty_opt(remote);

    Ok(Some(ClaimNextOpts {
        concert_id,
        issue_selector,
        holder,
        remote,
        json_out,
    }))
}

struct MergeToTrainOpts {
    concert_id: ConcertId,
    issue_raw: String,
    issue_selector: IssueSelector,
    branch: Option<String>,
    remote: Option<String>,
    train_max_override: Option<u64>,
    json_out: bool,
}

fn parse_merge_to_train_args(
    args: &[String],
    stdout: &mut dyn Write,
) -> Result<Option<MergeToTrainOpts>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut issue_raw: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut remote: Option<String> = None;
    let mut train_max_cli: Option<String> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => {
                concert_raw = Some(require_arg_value(args, idx, "--concert")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--issue" => {
                issue_raw = Some(require_arg_value(args, idx, "--issue")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--branch" => {
                branch = Some(require_arg_value(args, idx, "--branch")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--remote" => {
                remote = Some(require_arg_value(args, idx, "--remote")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--train-max" => {
                train_max_cli = Some(require_arg_value(args, idx, "--train-max")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => {
                write_out(stdout, MERGE_TO_TRAIN_USAGE)?;
                return Ok(None);
            }
            other => {
                return Err(CmdError::usage(format!(
                    "merge-to-train: unknown option: {other}"
                )));
            }
        }
    }

    let concert_str = non_empty_opt(concert_raw)
        .ok_or_else(|| CmdError::usage("merge-to-train: --concert is required"))?;
    let issue_str = non_empty_opt(issue_raw)
        .ok_or_else(|| CmdError::usage("merge-to-train: --issue is required"))?;
    let concert_id = ConcertId::parse(&concert_str)?;
    let train_max_override = match train_max_cli.as_deref() {
        Some(raw) => Some(parse_positive_train_limit("--train-max", raw)?),
        None => env::var("SYMPHONY_TRAIN_MAX")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|raw| parse_positive_train_limit("SYMPHONY_TRAIN_MAX", &raw))
            .transpose()?,
    };
    let issue_selector = IssueSelector::parse(&issue_str)?;

    Ok(Some(MergeToTrainOpts {
        concert_id,
        issue_raw: issue_str,
        issue_selector,
        branch: non_empty_opt(branch),
        remote: non_empty_opt(remote),
        train_max_override,
        json_out,
    }))
}

struct ParkOpts {
    concert_id: ConcertId,
    issue_raw: String,
    issue_selector: IssueSelector,
    kind: DiscoveryKind,
    reason: String,
    evidence_file: Option<PathBuf>,
    remote: Option<String>,
    json_out: bool,
}

fn parse_park_args(args: &[String], stdout: &mut dyn Write) -> Result<Option<ParkOpts>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut issue_raw: Option<String> = None;
    let mut kind_raw: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut evidence_file: Option<String> = None;
    let mut remote: Option<String> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => {
                concert_raw = Some(require_arg_value(args, idx, "--concert")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--issue" => {
                issue_raw = Some(require_arg_value(args, idx, "--issue")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--kind" => {
                kind_raw = Some(require_arg_value(args, idx, "--kind")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--reason" => {
                reason = Some(require_arg_value(args, idx, "--reason")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--evidence" => {
                evidence_file = Some(require_arg_value(args, idx, "--evidence")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--remote" => {
                remote = Some(require_arg_value(args, idx, "--remote")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => {
                write_out(stdout, PARK_USAGE)?;
                return Ok(None);
            }
            other => return Err(CmdError::usage(format!("park: unknown option: {other}"))),
        }
    }

    let concert_str =
        non_empty_opt(concert_raw).ok_or_else(|| CmdError::usage("park: --concert is required"))?;
    let issue_str =
        non_empty_opt(issue_raw).ok_or_else(|| CmdError::usage("park: --issue is required"))?;
    let kind_str =
        non_empty_opt(kind_raw).ok_or_else(|| CmdError::usage("park: --kind is required"))?;
    let reason =
        non_empty_opt(reason).ok_or_else(|| CmdError::usage("park: --reason is required"))?;

    let concert_id = ConcertId::parse(&concert_str)?;
    let kind = DiscoveryKind::parse(&kind_str)?;
    let issue_selector = IssueSelector::parse(&issue_str)?;

    let evidence_path = match non_empty_opt(evidence_file) {
        Some(path_str) => {
            let path = PathBuf::from(&path_str);
            if !path.is_file() || File::open(&path).is_err() {
                return Err(CmdError::usage(format!(
                    "park: evidence file not readable: {path_str}"
                )));
            }
            Some(path)
        }
        None => None,
    };

    Ok(Some(ParkOpts {
        concert_id,
        issue_raw: issue_str,
        issue_selector,
        kind,
        reason,
        evidence_file: evidence_path,
        remote: non_empty_opt(remote),
        json_out,
    }))
}

struct UnparkOpts {
    concert_id: ConcertId,
    issue_raw: String,
    issue_selector: IssueSelector,
    reason: Option<String>,
    json_out: bool,
}

fn parse_unpark_args(
    args: &[String],
    stdout: &mut dyn Write,
) -> Result<Option<UnparkOpts>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut issue_raw: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => {
                concert_raw = Some(require_arg_value(args, idx, "--concert")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--issue" => {
                issue_raw = Some(require_arg_value(args, idx, "--issue")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--reason" => {
                reason = Some(require_arg_value(args, idx, "--reason")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => {
                write_out(stdout, UNPARK_USAGE)?;
                return Ok(None);
            }
            other => return Err(CmdError::usage(format!("unpark: unknown option: {other}"))),
        }
    }

    let concert_str = non_empty_opt(concert_raw)
        .ok_or_else(|| CmdError::usage("unpark: --concert is required"))?;
    let issue_str =
        non_empty_opt(issue_raw).ok_or_else(|| CmdError::usage("unpark: --issue is required"))?;
    let concert_id = ConcertId::parse(&concert_str)?;
    let issue_selector = IssueSelector::parse(&issue_str)?;

    Ok(Some(UnparkOpts {
        concert_id,
        issue_raw: issue_str,
        issue_selector,
        reason: non_empty_opt(reason),
        json_out,
    }))
}

struct ReclaimOpts {
    concert_id: ConcertId,
    issue_raw: String,
    issue_selector: IssueSelector,
    reason: Option<String>,
    remote: Option<String>,
    force: bool,
    json_out: bool,
}

fn parse_reclaim_args(
    args: &[String],
    stdout: &mut dyn Write,
) -> Result<Option<ReclaimOpts>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut issue_raw: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut remote: Option<String> = None;
    let mut force = false;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => {
                concert_raw = Some(require_arg_value(args, idx, "--concert")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--issue" => {
                issue_raw = Some(require_arg_value(args, idx, "--issue")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--reason" => {
                reason = Some(require_arg_value(args, idx, "--reason")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--remote" => {
                remote = Some(require_arg_value(args, idx, "--remote")?.to_owned());
                idx = idx.saturating_add(2);
            }
            "--force" => {
                force = true;
                idx = idx.saturating_add(1);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => {
                write_out(stdout, RECLAIM_USAGE)?;
                return Ok(None);
            }
            other => return Err(CmdError::usage(format!("reclaim: unknown option: {other}"))),
        }
    }

    let concert_str = non_empty_opt(concert_raw)
        .ok_or_else(|| CmdError::usage("reclaim: --concert is required"))?;
    let issue_str =
        non_empty_opt(issue_raw).ok_or_else(|| CmdError::usage("reclaim: --issue is required"))?;
    let concert_id = ConcertId::parse(&concert_str)?;
    let issue_selector = IssueSelector::parse(&issue_str)?;

    Ok(Some(ReclaimOpts {
        concert_id,
        issue_raw: issue_str,
        issue_selector,
        reason: non_empty_opt(reason),
        remote: non_empty_opt(remote),
        force,
        json_out,
    }))
}

// ============================================================================
// Ref & repository helpers
// ============================================================================

struct LoadedConcert {
    state_ref: String,
    state_oid: String,
    state: ConcertState,
    dag: DagContainer,
}

fn load_concert(git: &GitAdapter, concert_id: &ConcertId) -> Result<LoadedConcert, CmdError> {
    let state_ref = concert_id.state_ref();
    let dag_ref = concert_id.dag_ref();

    let state_oid = git
        .ref_oid(&state_ref)?
        .ok_or_else(|| CmdError::domain(format!("concert '{concert_id}' not found")))?;
    let state_raw = git
        .ref_read_json(&state_ref)?
        .ok_or_else(|| CmdError::domain(format!("concert '{concert_id}' not found")))?;
    let dag_raw = git
        .ref_read_json(&dag_ref)?
        .ok_or_else(|| CmdError::domain(format!("dag ref missing for concert '{concert_id}'")))?;

    let state = ConcertState::from_json_str(&state_raw)?;
    let dag = DagContainer::from_json_str(&dag_raw)?;
    Ok(LoadedConcert {
        state_ref,
        state_oid,
        state,
        dag,
    })
}

fn load_discoveries(
    git: &GitAdapter,
    concert_id: &ConcertId,
) -> Result<(String, String, DiscoveriesContainer), CmdError> {
    let disc_ref = concert_id.discoveries_ref();
    let disc_oid = git.ref_oid(&disc_ref)?.ok_or_else(|| {
        CmdError::domain(format!(
            "discoveries ref missing for concert '{concert_id}'"
        ))
    })?;
    let disc_raw = git.ref_read_json(&disc_ref)?.ok_or_else(|| {
        CmdError::domain(format!(
            "discoveries ref missing for concert '{concert_id}'"
        ))
    })?;
    let discoveries = DiscoveriesContainer::from_json_str(&disc_raw)?;
    Ok((disc_ref, disc_oid, discoveries))
}

fn list_all_claims(
    git: &GitAdapter,
    remote_filter: Option<&str>,
) -> Result<Vec<ClaimPayload>, CmdError> {
    let mirror_prefix = remote_filter
        .filter(|r| !r.is_empty())
        .map(|r| format!("refs/symphony/remote/{r}/claims/"));
    let mut prefixes: Vec<&str> = vec!["refs/symphony/claims/"];
    if let Some(prefix) = &mirror_prefix {
        prefixes.push(prefix.as_str());
    }

    let entries = git.list_ref_json_entries(&prefixes)?;
    let mut dedup: BTreeMap<String, ClaimPayload> = BTreeMap::new();
    for entry in entries {
        if let Ok(mut claim) = ClaimPayload::from_json_str(&entry.payload_json) {
            claim.claim_ref = Some(entry.reference);
            let key = claim.dedup_key();
            dedup.entry(key).or_insert(claim);
        }
    }
    Ok(dedup.into_values().collect())
}

fn list_other_concerts_merged(
    git: &GitAdapter,
    self_concert: &ConcertId,
) -> Result<Vec<String>, CmdError> {
    let self_ref = self_concert.state_ref();
    let entries = git.list_ref_json_entries(&["refs/symphony/concerts/"])?;
    let mut merged = BTreeSet::new();
    for entry in entries {
        if entry.reference == self_ref || !entry.reference.ends_with("/state") {
            continue;
        }
        if let Ok(val) = parse_json(&entry.payload_json)
            && let Some(arr) = val.get("merged_tasks").and_then(JsonValue::as_array)
        {
            for item in arr {
                if let Some(issue) = item.as_str() {
                    merged.insert(issue.to_owned());
                }
            }
        }
    }
    Ok(merged.into_iter().collect())
}

struct ActiveClaimRef {
    reference: String,
    oid: String,
    payload: ClaimPayload,
}

fn find_claim_ref_for_issue(
    git: &GitAdapter,
    canonical: &IssueId,
) -> Result<Option<ActiveClaimRef>, CmdError> {
    let qref = canonical.claim_ref();
    if let Some(oid) = git.ref_oid(&qref)?
        && let Some(raw) = git.ref_read_json(&qref)?
    {
        let mut payload = ClaimPayload::from_json_str(&raw)?;
        payload.claim_ref = Some(qref.clone());
        return Ok(Some(ActiveClaimRef {
            reference: qref,
            oid,
            payload,
        }));
    }

    let lref = canonical.legacy_claim_ref();
    if let Some(oid) = git.ref_oid(&lref)?
        && let Some(raw) = git.ref_read_json(&lref)?
        && let Ok(mut payload) = ClaimPayload::from_json_str(&raw)
        && payload.legacy_matches_issue(canonical)
    {
        payload.claim_ref = Some(lref.clone());
        return Ok(Some(ActiveClaimRef {
            reference: lref,
            oid,
            payload,
        }));
    }

    Ok(None)
}

fn remote_admission_mirror_ref(remote: &str) -> String {
    format!("refs/symphony/remote/{remote}/admission")
}

fn read_admission_ledger(
    git: &GitAdapter,
    remote: &str,
    expected_oid: Option<&str>,
) -> AdmissionLedger {
    if expected_oid.is_none() {
        return AdmissionLedger::default();
    }
    let mirror = remote_admission_mirror_ref(remote);
    git.ref_read_json(&mirror)
        .ok()
        .flatten()
        .and_then(|raw| parse_json(&raw).ok())
        .and_then(|val| AdmissionLedger::from_json(&val).ok())
        .unwrap_or_default()
}

fn remote_release_claim_and_admission(
    git: &GitAdapter,
    remote: &str,
    claim_ref: &str,
    claim_oid: &str,
    canonical_issue: &str,
    stderr: &mut dyn Write,
) {
    match git.remote_try_delete_claim_cas(remote, claim_ref, claim_oid) {
        Ok(true) => {}
        Ok(false) => {
            let _ = writeln!(
                stderr,
                "{PROGRAM_NAME}: warning: could not delete remote claim {claim_ref} on {remote}"
            );
        }
        Err(err) => {
            let _ = writeln!(
                stderr,
                "{PROGRAM_NAME}: warning: could not delete remote claim {claim_ref} on {remote}: {err}"
            );
            if let Some(rel) = claim_ref.strip_prefix("refs/symphony/claims/") {
                let mirror = format!("refs/symphony/remote/{remote}/claims/{rel}");
                if let Ok(Some(oid)) = git.ref_oid(&mirror) {
                    let _ = git.ref_delete_cas(&mirror, &oid);
                }
            }
        }
    }

    let mirror = remote_admission_mirror_ref(remote);
    for _ in 0..REMOTE_ADMISSION_RELEASE_ATTEMPTS {
        let rem_adm_oid = match git.remote_fetch_admission(remote) {
            Ok(Some(oid)) => oid,
            Ok(None) => break,
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "{PROGRAM_NAME}: warning: could not release remote admission for {canonical_issue} on {remote}: {err}"
                );
                break;
            }
        };
        let ledger = read_admission_ledger(git, remote, Some(&rem_adm_oid));
        let Some(next_ledger) = ledger.without_claim(canonical_issue) else {
            break;
        };
        let msg = format!("symphony: release remote admission {canonical_issue}");
        let new_adm_oid = match git.ref_write_json_cas(
            &mirror,
            &next_ledger.to_json().to_pretty_string(),
            Some(&rem_adm_oid),
            &msg,
        ) {
            Ok(oid) => oid,
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "{PROGRAM_NAME}: warning: could not update remote admission mirror for {canonical_issue} on {remote}: {err}"
                );
                break;
            }
        };
        let update = RemoteCasUpdate {
            source: Some(new_adm_oid),
            remote_ref: String::from(ADMISSION_REF),
            expected_remote_oid: Some(rem_adm_oid),
        };
        match git.remote_push_atomic_cas(remote, &[update]) {
            Ok(()) => break,
            Err(GitError::RemoteCasConflict { .. }) => {}
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "{PROGRAM_NAME}: warning: could not release remote admission for {canonical_issue} on {remote}: {err}"
                );
                break;
            }
        }
    }
}

fn is_inside_managed_root(target: &Path, managed_root: &Path) -> bool {
    let norm_target = normalize_path_lexical(target);
    let norm_root = normalize_path_lexical(managed_root);
    norm_target != norm_root && norm_target.starts_with(&norm_root)
}

fn validate_safe_managed_path(
    git: &GitAdapter,
    target: &Path,
    allowed_root: &Path,
) -> Result<(), CmdError> {
    let main_root = git.repo_main_root()?;
    let home_dir = env::var_os("HOME").map(PathBuf::from);
    let norm_target = normalize_path_lexical(target);
    let norm_root = normalize_path_lexical(allowed_root);

    let is_forbidden = |p: &Path| {
        p.as_os_str().is_empty()
            || p == Path::new("/")
            || p == main_root
            || home_dir.as_deref() == Some(p)
    };
    if is_forbidden(&norm_target) {
        return Err(CmdError::usage(format!(
            "refusing unsafe path operation on: {}",
            target.display()
        )));
    }
    if is_forbidden(&norm_root) {
        return Err(CmdError::usage(format!(
            "refusing unsafe managed root: {}",
            allowed_root.display()
        )));
    }
    if !norm_target.starts_with(&norm_root) {
        return Err(CmdError::usage(format!(
            "path {} is outside managed directory {}",
            target.display(),
            allowed_root.display()
        )));
    }
    Ok(())
}

fn normalize_path_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(10).collect()
}

// ============================================================================
// claim-next
// ============================================================================

struct ClaimOutcome {
    claim: ClaimPayload,
    epoch: u64,
    resumed_branch: bool,
}

fn locked_claim_next(
    rt: &WorkerRuntime,
    opts: &ClaimNextOpts,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    let loaded = load_concert(&rt.git, &opts.concert_id)?;

    if !loaded.dag.is_admission_complete() {
        let reason = loaded
            .dag
            .admission
            .as_ref()
            .and_then(|a| a.reason.clone())
            .unwrap_or_else(|| String::from("missing Taskalisk plan admission metadata"));
        return Err(DomainError::AdmissionIncomplete {
            concert_id: opts.concert_id.as_str().to_owned(),
            reason,
        }
        .into());
    }

    let effective_remote = opts.remote.as_deref().or(loaded.state.remote.as_deref());
    if let Some(remote) = effective_remote
        && !rt.git.remote_exists(remote)?
    {
        return Err(CmdError::domain(format!(
            "claim-next: git remote not found: {remote}"
        )));
    }

    let now = rt.clock.now_iso();
    let other_merged = list_other_concerts_merged(&rt.git, &opts.concert_id)?;
    let max_attempts = if effective_remote.is_some() {
        REMOTE_CLAIM_MAX_ATTEMPTS
    } else {
        1
    };

    // For named `--issue` claims, resolve against the loaded DAG, state, and local claims
    // before contacting any remote so ambiguous or unresolved selectors fail closed with
    // exit 2 before any mirror ref can change. Also snapshot existing remote mirrors so any
    // refusal (exit 1) or remote-induced ambiguity leaves all local refs untouched.
    if let Some(selector) = &opts.issue_selector {
        let local_claims = list_all_claims(&rt.git, None)?;
        let _ = resolve_issue_selector(&loaded.dag, Some(&loaded.state), &local_claims, selector)?;
    }
    let mut mirror_guard = match (&opts.issue_selector, effective_remote) {
        (Some(_), Some(remote)) => Some(RemoteMirrorGuard::capture(&rt.git, remote)?),
        _ => None,
    };

    let mut outcome: Option<ClaimOutcome> = None;
    let mut last_named_issue: Option<IssueId> = None;
    for _ in 0..max_attempts {
        let attempt = try_claim_attempt(
            rt,
            &loaded,
            opts,
            effective_remote,
            &other_merged,
            &now,
            &mut last_named_issue,
            stdout,
        )?;
        match attempt {
            ClaimAttempt::Claimed(claimed) => {
                if let Some(guard) = mirror_guard.as_mut() {
                    guard.disarm();
                }
                outcome = Some(*claimed);
                break;
            }
            ClaimAttempt::RemoteConflict => {}
            ClaimAttempt::AllClaimedConcurrently => break,
        }
    }

    let Some(claimed) = outcome else {
        if let Some(named_issue) = last_named_issue {
            let violations = [ClaimViolation {
                rule: ClaimViolationRule::ClaimContention,
                detail: String::from(
                    "another worker or clone changed the claim or admission refs concurrently; retry",
                ),
            }];
            return refuse_named_claim(
                &opts.concert_id,
                named_issue.as_str(),
                &violations,
                opts.json_out,
                stdout,
            );
        }
        return Err(CmdError::domain(format!(
            "all frontier candidates were claimed concurrently for concert '{}'",
            opts.concert_id
        )));
    };

    render_claim_next_output(&claimed, opts.json_out, stdout)
}

/// Refuses `claim-next --issue` with exit 1, emitting one structured JSON object on stdout
/// when `--json` is set and summarizing every violated rule on stderr.
fn refuse_named_claim(
    concert_id: &ConcertId,
    issue: &str,
    violations: &[ClaimViolation],
    json_out: bool,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    let summary = violations
        .iter()
        .map(|v| format!("{} ({})", v.rule, v.detail))
        .collect::<Vec<_>>()
        .join("; ");
    if json_out {
        let primary_rule = violations
            .first()
            .map_or("not-on-frontier", |v| v.rule.as_str());
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("claim-refused"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(concert_id.as_str()),
        );
        obj.insert(String::from("issue"), JsonValue::from(issue));
        obj.insert(String::from("rule"), JsonValue::from(primary_rule));
        obj.insert(
            String::from("violations"),
            JsonValue::Array(violations.iter().map(ClaimViolation::to_json).collect()),
        );
        let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
        write_out(stdout, &text)?;
    }
    Err(CmdError::domain(format!(
        "claim-next refused for {issue} in concert '{concert_id}': {summary}"
    )))
}

/// Snapshots `refs/symphony/remote/<remote>/{claims/*,admission}` before a named
/// `claim-next --issue --remote` check and restores them on drop unless disarmed after
/// a successful claim, ensuring refused or usage-error named claims leave zero ref diffs.
struct RemoteMirrorGuard<'a> {
    git: &'a GitAdapter,
    claims_prefix: String,
    admission_ref: String,
    snapshot: BTreeMap<String, String>,
    armed: bool,
}

impl<'a> RemoteMirrorGuard<'a> {
    fn capture(git: &'a GitAdapter, remote: &str) -> Result<Self, CmdError> {
        let claims_prefix = format!("refs/symphony/remote/{remote}/claims/");
        let admission_ref = remote_admission_mirror_ref(remote);
        let mut snapshot = BTreeMap::new();
        for entry in git.list_refs(&[&claims_prefix, &admission_ref])? {
            snapshot.insert(entry.reference, entry.oid);
        }
        Ok(Self {
            git,
            claims_prefix,
            admission_ref,
            snapshot,
            armed: true,
        })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RemoteMirrorGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let current: BTreeMap<String, String> = self
            .git
            .list_refs(&[&self.claims_prefix, &self.admission_ref])
            .unwrap_or_default()
            .into_iter()
            .map(|e| (e.reference, e.oid))
            .collect();

        // Delete newly created mirror refs and revert modified ones.
        for (refname, cur_oid) in &current {
            match self.snapshot.get(refname) {
                None => {
                    let _ = self.git.ref_delete_cas(refname, cur_oid);
                }
                Some(old_oid) if old_oid != cur_oid => {
                    let _ = self.git.ref_update_oid_cas(refname, old_oid, Some(cur_oid));
                }
                Some(_) => {}
            }
        }
        // Recreate any previously existing mirror refs that were pruned during fetch.
        for (refname, old_oid) in &self.snapshot {
            if !current.contains_key(refname) {
                let _ = self.git.ref_update_oid_cas(refname, old_oid, None);
            }
        }
    }
}

enum ClaimAttempt {
    Claimed(Box<ClaimOutcome>),
    RemoteConflict,
    AllClaimedConcurrently,
}

#[allow(
    clippy::too_many_arguments,
    reason = "claim attempt coordinates remote fetch, frontier evaluation, named selector refusal, and CAS claim"
)]
fn try_claim_attempt(
    rt: &WorkerRuntime,
    loaded: &LoadedConcert,
    opts: &ClaimNextOpts,
    effective_remote: Option<&str>,
    other_merged: &[String],
    now: &str,
    last_named_issue: &mut Option<IssueId>,
    stdout: &mut dyn Write,
) -> Result<ClaimAttempt, CmdError> {
    let rem_adm_oid = if let Some(remote) = effective_remote {
        // Fetch admission ledger BEFORE claims so claims published prior to this OID are visible.
        let oid = rt.git.remote_fetch_admission(remote)?;
        rt.git.remote_fetch_claims(remote)?;
        oid
    } else {
        None
    };

    let all_claims = list_all_claims(&rt.git, effective_remote)?;
    let details = compute_frontier_details(
        &loaded.dag,
        &FrontierContext::from_state(&loaded.state),
        &all_claims,
        other_merged,
    );

    if let Some(selector) = &opts.issue_selector {
        return try_claim_named_attempt(
            rt,
            loaded,
            opts,
            selector,
            effective_remote,
            rem_adm_oid.as_deref(),
            &all_claims,
            other_merged,
            &details,
            now,
            last_named_issue,
            stdout,
        );
    }

    if details.eligible.is_empty() {
        let withheld_summary = if details.withheld.is_empty() {
            None
        } else {
            let summary = details
                .withheld
                .iter()
                .map(|w| format!("{} ({})", w.entry.id, w.reasons.join("; ")))
                .collect::<Vec<_>>()
                .join(", ");
            Some(summary)
        };
        return Err(DomainError::NoClaimableTasks {
            concert_id: opts.concert_id.as_str().to_owned(),
            withheld_summary,
        }
        .into());
    }

    let mut skip_normalized = BTreeSet::new();
    for cand in &details.eligible {
        let cand_id = IssueId::parse(&cand.id)?;
        if find_claim_ref_for_issue(&rt.git, &cand_id)?.is_some() {
            skip_normalized.insert(cand_id.normalized().to_owned());
            continue;
        }

        let transition = plan_claim_next(
            &loaded.dag,
            &loaded.state,
            &all_claims,
            other_merged,
            &ClaimNextInput {
                holder: opts.holder.clone(),
                skip_normalized: skip_normalized.clone(),
                now: now.to_owned(),
            },
        )?;

        let cref = transition
            .claim
            .claim_ref
            .clone()
            .unwrap_or_else(|| cand_id.claim_ref());
        let claim_json = transition.claim.to_json().to_pretty_string();
        let claim_msg = format!(
            "symphony({}): claim {} by {}",
            opts.concert_id, transition.claim.issue, opts.holder
        );

        let claim_oid = match rt
            .git
            .ref_try_create_json_cas(&cref, &claim_json, &claim_msg)
        {
            Ok(oid) => oid,
            Err(GitError::CasConflict { .. }) => {
                skip_normalized.insert(cand_id.normalized().to_owned());
                continue;
            }
            Err(other) => return Err(other.into()),
        };

        return finalize_claimed_candidate(
            rt,
            loaded,
            opts,
            effective_remote,
            rem_adm_oid.as_deref(),
            &cref,
            &claim_oid,
            transition,
        );
    }

    Ok(ClaimAttempt::AllClaimedConcurrently)
}

#[allow(
    clippy::too_many_arguments,
    reason = "named claim attempt enforces frontier admissibility and remote admission CAS on the exact selected issue"
)]
fn try_claim_named_attempt(
    rt: &WorkerRuntime,
    loaded: &LoadedConcert,
    opts: &ClaimNextOpts,
    selector: &IssueSelector,
    effective_remote: Option<&str>,
    rem_adm_oid: Option<&str>,
    all_claims: &[ClaimPayload],
    other_merged: &[String],
    details: &symphony_core::graph::FrontierDetails,
    now: &str,
    last_named_issue: &mut Option<IssueId>,
    stdout: &mut dyn Write,
) -> Result<ClaimAttempt, CmdError> {
    let named_issue =
        resolve_issue_selector(&loaded.dag, Some(&loaded.state), all_claims, selector)?;
    *last_named_issue = Some(named_issue.clone());

    let named_key = named_issue.normalized();
    let eligible_entry = details
        .eligible
        .iter()
        .find(|entry| normalize_issue_key(&entry.id) == named_key)
        .cloned();

    let Some(entry) = eligible_entry else {
        let query = InadmissibleQuery {
            dag_container: &loaded.dag,
            state: &loaded.state,
            all_claims,
            other_concerts_merged: other_merged,
            details,
        };
        let violations = explain_inadmissible(&query, named_issue.as_str());
        refuse_named_claim(
            &opts.concert_id,
            named_issue.as_str(),
            &violations,
            opts.json_out,
            stdout,
        )?;
        return Ok(ClaimAttempt::AllClaimedConcurrently);
    };

    if find_claim_ref_for_issue(&rt.git, &named_issue)?.is_some() {
        return Ok(if effective_remote.is_some() {
            ClaimAttempt::RemoteConflict
        } else {
            ClaimAttempt::AllClaimedConcurrently
        });
    }

    let transition = build_claim_transition(&loaded.state, entry, &opts.holder, now)?;
    let cref = transition
        .claim
        .claim_ref
        .clone()
        .unwrap_or_else(|| named_issue.claim_ref());
    let claim_json = transition.claim.to_json().to_pretty_string();
    let claim_msg = format!(
        "symphony({}): claim {} by {}",
        opts.concert_id, transition.claim.issue, opts.holder
    );

    let claim_oid = match rt
        .git
        .ref_try_create_json_cas(&cref, &claim_json, &claim_msg)
    {
        Ok(oid) => oid,
        Err(GitError::CasConflict { .. }) => {
            return Ok(if effective_remote.is_some() {
                ClaimAttempt::RemoteConflict
            } else {
                ClaimAttempt::AllClaimedConcurrently
            });
        }
        Err(other) => return Err(other.into()),
    };

    finalize_claimed_candidate(
        rt,
        loaded,
        opts,
        effective_remote,
        rem_adm_oid,
        &cref,
        &claim_oid,
        transition,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "remote admission CAS finalization requires claim ref, OID, remote, and planned transition"
)]
fn finalize_claimed_candidate(
    rt: &WorkerRuntime,
    loaded: &LoadedConcert,
    opts: &ClaimNextOpts,
    effective_remote: Option<&str>,
    rem_adm_oid: Option<&str>,
    cref: &str,
    claim_oid: &str,
    transition: symphony_core::state::ClaimTransition,
) -> Result<ClaimAttempt, CmdError> {
    if let Some(remote) = effective_remote {
        let base_ledger = read_admission_ledger(&rt.git, remote, rem_adm_oid);
        let new_ledger = base_ledger.with_claim(transition.claim.clone());
        let admit_msg = format!(
            "symphony({}): admit {} by {}",
            opts.concert_id, transition.claim.issue, opts.holder
        );
        match rt.git.remote_try_push_claim_with_admission_cas(
            remote,
            cref,
            &new_ledger.to_json().to_pretty_string(),
            rem_adm_oid,
            &admit_msg,
        ) {
            Ok(_) => {}
            Err(GitError::RemoteCasConflict { .. }) => {
                let _ = rt.git.ref_delete_cas(cref, claim_oid);
                return Ok(ClaimAttempt::RemoteConflict);
            }
            Err(other) => {
                let _ = rt.git.ref_delete_cas(cref, claim_oid);
                return Err(other.into());
            }
        }
    }

    let (final_worktree, resumed_branch) = ensure_task_worktree(
        &rt.git,
        &loaded.state,
        &transition.claim.branch,
        &transition.claim.worktree,
    )?;

    let state_msg = format!(
        "symphony({}): claimed {} epoch={}",
        opts.concert_id, transition.claim.issue, transition.state.epoch
    );
    rt.git.ref_write_json_cas(
        &loaded.state_ref,
        &transition.state.to_json_pretty(),
        Some(&loaded.state_oid),
        &state_msg,
    )?;

    let mut claim = transition.claim;
    claim.worktree = final_worktree;
    Ok(ClaimAttempt::Claimed(Box::new(ClaimOutcome {
        claim,
        epoch: transition.state.epoch,
        resumed_branch,
    })))
}

fn ensure_task_worktree(
    git: &GitAdapter,
    state: &ConcertState,
    branch: &str,
    default_worktree: &str,
) -> Result<(String, bool), CmdError> {
    let concert_wt_dir = Path::new(&state.worktrees_dir).join(state.concert_id.as_str());
    fs::create_dir_all(&concert_wt_dir).map_err(|err| {
        CmdError::domain(format!(
            "failed to create worktree directory {}: {err}",
            concert_wt_dir.display()
        ))
    })?;
    let _ = git.worktree_prune();

    if git.branch_exists(branch)? {
        if let Some(existing_wt) = git.find_worktree_for_branch(branch)? {
            return Ok((existing_wt.to_string_lossy().into_owned(), true));
        }
        git.worktree_add(
            Path::new(default_worktree),
            &WorktreeAddSpec::ExistingBranch {
                branch: branch.to_owned(),
            },
        )?;
        Ok((default_worktree.to_owned(), true))
    } else {
        git.worktree_add(
            Path::new(default_worktree),
            &WorktreeAddSpec::NewBranch {
                branch: branch.to_owned(),
                start_point: state.active_train.branch.clone(),
            },
        )?;
        Ok((default_worktree.to_owned(), false))
    }
}

fn render_claim_next_output(
    outcome: &ClaimOutcome,
    json_out: bool,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    if json_out {
        let mut obj = match outcome.claim.to_json() {
            JsonValue::Object(map) => map,
            _ => JsonObject::new(),
        };
        obj.insert(String::from("event"), JsonValue::from("claim-next"));
        obj.insert(String::from("epoch"), JsonValue::from(outcome.epoch));
        obj.insert(
            String::from("resumed_branch"),
            JsonValue::from(outcome.resumed_branch),
        );
        let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
        write_out(stdout, &text)
    } else {
        let text = format!(
            "Claimed {} (epoch {})\n  holder:     {}\n  branch:     {} (resumed={})\n  worktree:   {}\n  base_train: {}\n",
            outcome.claim.issue,
            outcome.epoch,
            outcome.claim.holder,
            outcome.claim.branch,
            outcome.resumed_branch,
            outcome.claim.worktree,
            outcome.claim.base_train,
        );
        write_out(stdout, &text)
    }
}

// ============================================================================
// merge-to-train
// ============================================================================

fn pre_boarding_verify(
    rt: &WorkerRuntime,
    opts: &MergeToTrainOpts,
    stdout: &mut dyn Write,
) -> Result<Option<VerifiedTipEvidence>, CmdError> {
    let loaded = load_concert(&rt.git, &opts.concert_id)?;
    let Some(verify_cmd) = loaded
        .state
        .verify_cmd
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
    else {
        return Ok(None);
    };

    let effective_remote = opts.remote.as_deref().or(loaded.state.remote.as_deref());
    let before_claims = list_all_claims(&rt.git, effective_remote)?;
    let canonical = resolve_issue_selector(
        &loaded.dag,
        Some(&loaded.state),
        &before_claims,
        &opts.issue_selector,
    )?;
    let active_claim = find_claim_ref_for_issue(&rt.git, &canonical)?
        .ok_or_else(|| CmdError::domain(format!("issue '{canonical}' is not currently claimed")))?;
    let branch = opts
        .branch
        .clone()
        .unwrap_or_else(|| active_claim.payload.branch.clone());
    let task_wt = active_claim.payload.worktree.clone();

    validate_merge_preconditions(
        &loaded,
        &active_claim.payload,
        &opts.concert_id,
        &canonical,
        &branch,
        &task_wt,
        opts.json_out,
        stdout,
    )?;

    let (task_wt_path, tip_sha) =
        resolve_task_worktree_for_verify(&rt.git, &branch, &task_wt, opts.branch.is_some())?;
    ensure_clean_task_worktree(
        &rt.git,
        &task_wt_path,
        &canonical,
        &branch,
        "before running verify_cmd",
    )?;
    run_verify_subprocess(
        &verify_cmd,
        &task_wt_path,
        &opts.concert_id,
        &canonical,
        &branch,
        &tip_sha,
    )?;
    ensure_clean_task_worktree(
        &rt.git,
        &task_wt_path,
        &canonical,
        &branch,
        "after running verify_cmd",
    )?;

    Ok(Some(VerifiedTipEvidence {
        issue: canonical,
        branch,
        tip_sha: Oid::parse(&tip_sha)?,
        verify_cmd,
    }))
}

fn resolve_task_worktree_for_verify(
    git: &GitAdapter,
    branch: &str,
    claim_worktree: &str,
    branch_overridden: bool,
) -> Result<(PathBuf, String), CmdError> {
    if !git.branch_exists(branch)? {
        return Err(CmdError::domain(format!(
            "merge-to-train: branch does not exist: {branch}"
        )));
    }
    let tip_sha = git.resolve_commit(&format!("refs/heads/{branch}"), None)?;
    let claimed_path = PathBuf::from(claim_worktree);
    let wt_path = if !branch_overridden && claimed_path.is_dir() {
        claimed_path
    } else if let Some(found) = git.find_worktree_for_branch(branch)? {
        found
    } else if claimed_path.is_dir() {
        claimed_path
    } else {
        return Err(CmdError::domain(format!(
            "merge-to-train: task worktree missing at {claim_worktree} (cannot run verify_cmd)"
        )));
    };
    let wt_head = git.resolve_commit("HEAD", Some(&wt_path))?;
    if wt_head != tip_sha {
        return Err(CmdError::domain(format!(
            "merge-to-train: task worktree {} HEAD ({wt_head}) does not match refs/heads/{branch} ({tip_sha})",
            wt_path.display()
        )));
    }
    Ok((wt_path, tip_sha))
}

fn ensure_clean_task_worktree(
    git: &GitAdapter,
    task_wt: &Path,
    canonical: &IssueId,
    branch: &str,
    phase: &str,
) -> Result<(), CmdError> {
    let dirty = git.worktree_dirty_entries(task_wt)?;
    if dirty.is_empty() {
        return Ok(());
    }
    let preview: Vec<&str> = dirty.iter().take(5).map(String::as_str).collect();
    Err(CmdError::domain_raw(format!(
        "{PROGRAM_NAME}: merge-to-train: refusing to board {canonical} ({branch}): task worktree {} has uncommitted changes {phase}: {}\n  Your claim, branch ({branch}), and worktree ({}) have been preserved.\n",
        task_wt.display(),
        preview.join(", "),
        task_wt.display()
    )))
}

fn run_verify_subprocess(
    verify_cmd: &str,
    task_wt: &Path,
    concert_id: &ConcertId,
    canonical: &IssueId,
    branch: &str,
    tip_sha: &str,
) -> Result<(), CmdError> {
    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg(verify_cmd)
        .current_dir(task_wt)
        .env("SYMPHONY_CONCERT_ID", concert_id.as_str())
        .env("SYMPHONY_ISSUE", canonical.as_str())
        .env("SYMPHONY_BRANCH", branch)
        .env("SYMPHONY_TASK_TIP_SHA", tip_sha)
        .env("SYMPHONY_TASK_WORKTREE", task_wt);
    GitEnvOverrides::clear_for_other_worktree(&mut cmd);
    let out = cmd.output().map_err(|err| {
        CmdError::domain(format!(
            "merge-to-train: failed to spawn verify_cmd via bash: {err}"
        ))
    })?;
    if out.status.success() {
        return Ok(());
    }

    let status_desc = out.status.code().map_or_else(
        || String::from("terminated by signal"),
        |code| format!("exit status {code}"),
    );
    let stderr_text = String::from_utf8_lossy(&out.stderr);
    let stdout_text = String::from_utf8_lossy(&out.stdout);
    let mut detail = String::new();
    if !stderr_text.trim().is_empty() {
        detail.push_str(stderr_text.trim());
    }
    if !stdout_text.trim().is_empty() {
        if !detail.is_empty() {
            detail.push('\n');
        }
        detail.push_str(stdout_text.trim());
    }
    let clipped: String = detail.chars().take(MAX_VERIFY_OUTPUT_CHARS).collect();
    let output_section = if clipped.is_empty() {
        String::new()
    } else {
        format!("  Output:\n  {clipped}\n")
    };

    Err(CmdError::domain_raw(format!(
        "{PROGRAM_NAME}: merge-to-train: pre-boarding verify_cmd failed ({status_desc}) for {canonical} at {tip_sha}\n  Command: {verify_cmd}\n{output_section}  Your claim, branch ({branch}), and worktree ({}) have been preserved.\n",
        task_wt.display()
    )))
}

struct LockedVerifyContext<'a> {
    canonical: &'a IssueId,
    branch: &'a str,
    task_wt: &'a str,
    branch_overridden: bool,
    task_tip_sha: &'a str,
}

fn verify_locked_tip_and_cleanliness(
    git: &GitAdapter,
    state: &ConcertState,
    ctx: &LockedVerifyContext<'_>,
    verified: Option<&VerifiedTipEvidence>,
) -> Result<(), CmdError> {
    let task_tip_oid = Oid::parse(ctx.task_tip_sha)?;
    validate_verified_tip(state, ctx.canonical, ctx.branch, &task_tip_oid, verified)?;
    if state
        .verify_cmd
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        let (verify_wt, _) =
            resolve_task_worktree_for_verify(git, ctx.branch, ctx.task_wt, ctx.branch_overridden)?;
        ensure_clean_task_worktree(
            git,
            &verify_wt,
            ctx.canonical,
            ctx.branch,
            "under merge lock",
        )?;
    }
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "locked merge-to-train coordinates preconditions, limits, verified tip, merge, persistence, and reporting"
)]
fn locked_merge_to_train(
    rt: &WorkerRuntime,
    opts: &MergeToTrainOpts,
    verified: Option<&VerifiedTipEvidence>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), CmdError> {
    let loaded = load_concert(&rt.git, &opts.concert_id)?;
    let effective_remote = opts.remote.as_deref().or(loaded.state.remote.as_deref());
    let before_claims = list_all_claims(&rt.git, effective_remote)?;
    let other_merged = list_other_concerts_merged(&rt.git, &opts.concert_id)?;

    let canonical = resolve_issue_selector(
        &loaded.dag,
        Some(&loaded.state),
        &before_claims,
        &opts.issue_selector,
    )?;

    let active_claim = find_claim_ref_for_issue(&rt.git, &canonical)?
        .ok_or_else(|| CmdError::domain(format!("issue '{canonical}' is not currently claimed")))?;

    let branch = opts
        .branch
        .clone()
        .unwrap_or_else(|| active_claim.payload.branch.clone());
    let task_wt = active_claim.payload.worktree.clone();

    validate_merge_preconditions(
        &loaded,
        &active_claim.payload,
        &opts.concert_id,
        &canonical,
        &branch,
        &task_wt,
        opts.json_out,
        stdout,
    )?;

    let train_wt =
        verify_merge_branch_and_train(&rt.git, &loaded.state, &opts.concert_id, &branch)?;
    let train_ref = format!("refs/heads/{}", loaded.state.active_train.branch);
    let before_train_sha = rt.git.resolve_commit(&train_ref, None)?;
    let task_tip_sha = rt
        .git
        .resolve_commit(&format!("refs/heads/{branch}"), None)?;
    let (effective_limits, cumulative_diff) = resolve_and_enforce_train_limits(
        &rt.git,
        &loaded.state,
        opts.train_max_override,
        &train_wt,
        &canonical,
        &branch,
        &task_wt,
        &before_train_sha,
        &task_tip_sha,
    )?;
    verify_locked_tip_and_cleanliness(
        &rt.git,
        &loaded.state,
        &LockedVerifyContext {
            canonical: &canonical,
            branch: &branch,
            task_wt: &task_wt,
            branch_overridden: opts.branch.is_some(),
            task_tip_sha: &task_tip_sha,
        },
        verified,
    )?;
    rt.git
        .verify_checkout(&train_wt, &train_ref, &before_train_sha)?;
    let pending_ref = canonical.pending_merge_ref(&opts.concert_id);
    let merge_msg = format!(
        "symphony({}): board {canonical} ({branch})",
        opts.concert_id
    );

    let (merge_sha, pending_oid) = execute_or_recover_merge(
        rt,
        &loaded.state,
        &canonical,
        &branch,
        &task_wt,
        &train_wt,
        &before_train_sha,
        &task_tip_sha,
        &pending_ref,
        &merge_msg,
    )?;

    let transition = apply_merge_to_train(
        &loaded.dag,
        &loaded.state,
        &before_claims,
        &other_merged,
        &MergeToTrainInput {
            issue: canonical.clone(),
            branch: branch.clone(),
            merge_sha: Oid::parse(&merge_sha)?,
            claim: active_claim.payload.clone(),
            train_max: usize::try_from(effective_limits.max_issues).unwrap_or(usize::MAX),
            now: rt.clock.now_iso(),
        },
    )?;

    persist_merge_and_release_claim(
        &rt.git,
        &loaded,
        &transition.state,
        &active_claim,
        &canonical,
        &pending_ref,
        pending_oid.as_deref(),
        effective_remote,
        &task_wt,
        stderr,
    )?;

    emit_post_merge_report(
        &rt.git,
        &loaded,
        &transition.state,
        &before_claims,
        &other_merged,
        effective_remote,
        &canonical,
        &branch,
        &merge_sha,
        effective_limits,
        cumulative_diff,
        opts,
        stdout,
    )
}

fn verify_merge_branch_and_train(
    git: &GitAdapter,
    state: &ConcertState,
    concert_id: &ConcertId,
    branch: &str,
) -> Result<PathBuf, CmdError> {
    if !git.branch_exists(branch)? {
        return Err(CmdError::domain(format!(
            "merge-to-train: branch does not exist: {branch}"
        )));
    }

    let train_wt = PathBuf::from(&state.active_train.worktree);
    if !train_wt.is_dir() {
        return Err(CmdError::domain(format!(
            "merge-to-train: active train worktree missing at {} (run 'symphony resume --concert {concert_id}')",
            train_wt.display()
        )));
    }
    if !git.is_worktree_clean(&train_wt)? {
        return Err(CmdError::domain(format!(
            "merge-to-train: active train worktree {} is not clean",
            train_wt.display()
        )));
    }
    Ok(train_wt)
}

#[allow(
    clippy::too_many_arguments,
    reason = "post-merge persistence atomically updates state, deletes intent/claim, and cleans remote + worktree"
)]
fn persist_merge_and_release_claim(
    git: &GitAdapter,
    loaded: &LoadedConcert,
    next_state: &ConcertState,
    active_claim: &ActiveClaimRef,
    canonical: &IssueId,
    pending_ref: &str,
    pending_oid: Option<&str>,
    effective_remote: Option<&str>,
    task_wt: &str,
    stderr: &mut dyn Write,
) -> Result<(), CmdError> {
    let state_msg = format!(
        "symphony({}): merged {canonical} to {} epoch={}",
        loaded.state.concert_id, loaded.state.active_train.branch, next_state.epoch
    );
    git.ref_write_json_cas(
        &loaded.state_ref,
        &next_state.to_json_pretty(),
        Some(&loaded.state_oid),
        &state_msg,
    )?;

    if let Some(p_oid) = pending_oid {
        let _ = git.ref_delete_cas(pending_ref, p_oid);
    }
    git.ref_delete_cas(&active_claim.reference, &active_claim.oid)?;

    if let Some(remote) = effective_remote {
        remote_release_claim_and_admission(
            git,
            remote,
            &active_claim.reference,
            &active_claim.oid,
            canonical.as_str(),
            stderr,
        );
    }

    tidy_clean_task_worktree(git, &loaded.state, task_wt)
}

#[allow(
    clippy::too_many_arguments,
    reason = "post-merge frontier delta requires pre-merge, post-merge, and train-limit context"
)]
fn emit_post_merge_report(
    git: &GitAdapter,
    loaded: &LoadedConcert,
    next_state: &ConcertState,
    before_claims: &[ClaimPayload],
    other_merged: &[String],
    effective_remote: Option<&str>,
    canonical: &IssueId,
    branch: &str,
    merge_sha: &str,
    effective_limits: TrainLimits,
    cumulative_diff: Option<TrainDiffSummary>,
    opts: &MergeToTrainOpts,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    // Recompute post-merge frontier from live claim refs (including pruned remote mirrors),
    // matching Bash `list_all_claims_json "$remote"` after remote mirror pruning.
    let before_details = compute_frontier_details(
        &loaded.dag,
        &FrontierContext::from_state(&loaded.state),
        before_claims,
        other_merged,
    );
    let before_ids: BTreeSet<String> = before_details
        .eligible
        .iter()
        .map(|e| e.id.clone())
        .collect();
    let after_claims = list_all_claims(git, effective_remote)?;
    let after_details = compute_frontier_details(
        &loaded.dag,
        &FrontierContext::from_state(next_state),
        &after_claims,
        other_merged,
    );
    let newly_unlocked: Vec<_> = after_details
        .eligible
        .iter()
        .filter(|e| !before_ids.contains(&e.id))
        .cloned()
        .collect();
    let train_slug = loaded.state.active_train.slug.as_str();
    let boarded_count = next_state.train_issues.get(train_slug).map_or(0, Vec::len);
    let remaining_self_claims = after_claims
        .iter()
        .filter(|c| c.concert_id == opts.concert_id.as_str())
        .count();
    let frontier_remaining = after_details.eligible.len();
    let withheld_count = after_details.withheld.len();
    let train_ready_to_depart =
        train_caps_reached(effective_limits, boarded_count, cumulative_diff)
            || (frontier_remaining == 0 && remaining_self_claims == 0);

    let report = MergeReport {
        concert_id: opts.concert_id.as_str(),
        issue: canonical.as_str(),
        train: train_slug,
        train_branch: &loaded.state.active_train.branch,
        branch,
        merge_sha,
        epoch: next_state.epoch,
        newly_unlocked: &newly_unlocked,
        frontier_remaining,
        withheld_count,
        train_issue_count: boarded_count,
        train_ready_to_depart,
    };
    render_merge_output(&report, opts.json_out, stdout)
}

#[allow(
    clippy::too_many_arguments,
    reason = "limit enforcement binds exact train and candidate OIDs alongside recovery context"
)]
fn resolve_and_enforce_train_limits(
    git: &GitAdapter,
    state: &ConcertState,
    train_max_override: Option<u64>,
    train_wt: &Path,
    canonical: &IssueId,
    branch: &str,
    task_wt: &str,
    before_train_sha: &str,
    task_tip_sha: &str,
) -> Result<(TrainLimits, Option<TrainDiffSummary>), CmdError> {
    let effective_limits = state
        .effective_train_limits()
        .with_tightened_max_issues(train_max_override)?;
    // Check issue count first before invoking any git diff subprocesses.
    if let Err(err) = validate_train_limits(state, effective_limits, None, canonical) {
        return Err(format_train_limit_error(
            &err, state, canonical, branch, task_wt,
        ));
    }

    if !effective_limits.has_diff_limits() {
        return Ok((effective_limits, None));
    }

    let base_ref = if state.active_train.base_ref.is_empty() {
        state.base_branch.as_str()
    } else {
        state.active_train.base_ref.as_str()
    };
    let summary =
        measure_prospective_train_diff(git, train_wt, base_ref, before_train_sha, task_tip_sha)?;

    if let Err(err) = validate_train_limits(state, effective_limits, Some(summary), canonical) {
        return Err(format_train_limit_error(
            &err, state, canonical, branch, task_wt,
        ));
    }

    Ok((effective_limits, Some(summary)))
}

fn measure_prospective_train_diff(
    git: &GitAdapter,
    train_wt: &Path,
    base_ref: &str,
    before_train_sha: &str,
    task_tip_sha: &str,
) -> Result<TrainDiffSummary, CmdError> {
    if let Some(merged_tree) =
        git.merge_tree_write_tree(before_train_sha, task_tip_sha, Some(train_wt))?
    {
        let mb_train = git.merge_base(base_ref, before_train_sha, Some(train_wt))?;
        let effective_base = match git.merge_base(base_ref, task_tip_sha, Some(train_wt)) {
            Ok(mb_task)
                if mb_task != mb_train
                    && git.is_ancestor(&mb_train, &mb_task, Some(train_wt))? =>
            {
                mb_task
            }
            _ => mb_train,
        };
        let merged_raw = git.diff_trees_numstat_z(&effective_base, &merged_tree, Some(train_wt))?;
        let merged_entries = parse_numstat_z(&merged_raw)?;
        return Ok(summarize_cumulative_diff(&merged_entries, &[]));
    }

    // Fallback when merge-tree --write-tree detects a conflict (letting merge_no_ff produce the
    // clean merge-conflict error if conservative caps pass) or on Git < 2.38 lacking --write-tree.
    let train_raw = git.diff_numstat_z(base_ref, before_train_sha, Some(train_wt))?;
    let cand_raw = git.diff_numstat_z(before_train_sha, task_tip_sha, Some(train_wt))?;
    let train_entries = parse_numstat_z(&train_raw)?;
    let cand_entries = parse_numstat_z(&cand_raw)?;
    Ok(summarize_cumulative_diff(&train_entries, &cand_entries))
}

fn format_train_limit_error(
    err: &DomainError,
    state: &ConcertState,
    canonical: &IssueId,
    branch: &str,
    task_wt: &str,
) -> CmdError {
    let train_is_empty = matches!(
        err,
        DomainError::TrainLimitExceeded {
            train_is_empty: true,
            ..
        }
    );
    if train_is_empty {
        CmdError::domain_raw(format!(
            "{PROGRAM_NAME}: {err}\n  Your claim, branch ({branch}), and worktree ({task_wt}) have been preserved.\n  Recovery: this single task exceeds the cap on an empty train (flip-train refuses an empty train). Split or reduce the task, raise the cap, or run 'git symphony park --concert {} --issue {canonical} --kind blocked --reason \"exceeds train cap\"' for the Dispatcher.\n",
            state.concert_id
        ))
    } else {
        CmdError::domain_raw(format!(
            "{PROGRAM_NAME}: {err}\n  Your claim, branch ({branch}), and worktree ({task_wt}) have been preserved.\n  Recovery: run 'git symphony flip-train --concert {}' to start a new train, then retry merge-to-train.\n",
            state.concert_id
        ))
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "precondition refusal formatting needs claim, train, and output context"
)]
fn validate_merge_preconditions(
    loaded: &LoadedConcert,
    claim: &ClaimPayload,
    concert_id: &ConcertId,
    canonical: &IssueId,
    branch: &str,
    task_wt: &str,
    json_out: bool,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    match validate_board_preconditions(&loaded.dag, &loaded.state, claim, concert_id, canonical) {
        Ok(()) => Ok(()),
        Err(DomainError::EjectionHoldActive { issue, reason }) => {
            Err(CmdError::domain_raw(format!(
                "{PROGRAM_NAME}: refusing to board {issue}: active ejection hold ({reason})\n  Your claim, branch ({branch}), and worktree ({task_wt}) have been preserved.\n  Recovery: once prerequisites are restored and your branch is revalidated, run: git symphony reconcile --concert {concert_id} --issue {issue} (or park / reclaim).\n"
            )))
        }
        Err(DomainError::PrerequisitesUnsatisfied { issue, unsatisfied }) => {
            Err(CmdError::domain_raw(format!(
                "{PROGRAM_NAME}: refusing to board {issue}: unsatisfied or held prerequisite(s): {}\n  Your claim, branch ({branch}), and worktree ({task_wt}) have been preserved.\n",
                unsatisfied.join(", ")
            )))
        }
        Err(DomainError::WaveBoundary {
            active_train,
            blocking_boarded_issues,
        }) => {
            if json_out {
                let mut obj = JsonObject::new();
                obj.insert(String::from("event"), JsonValue::from("merge-to-train"));
                obj.insert(String::from("ok"), JsonValue::from(false));
                obj.insert(String::from("reason"), JsonValue::from("wave_boundary"));
                obj.insert(
                    String::from("concert_id"),
                    JsonValue::from(concert_id.as_str()),
                );
                obj.insert(String::from("issue"), JsonValue::from(canonical.as_str()));
                obj.insert(
                    String::from("train"),
                    JsonValue::from(loaded.state.active_train.slug.as_str()),
                );
                obj.insert(
                    String::from("active_train"),
                    JsonValue::from(active_train.as_str()),
                );
                obj.insert(
                    String::from("blocking_boarded_issues"),
                    JsonValue::Array(
                        blocking_boarded_issues
                            .iter()
                            .map(|id| JsonValue::from(id.as_str()))
                            .collect(),
                    ),
                );
                obj.insert(String::from("train_ready_to_depart"), JsonValue::from(true));
                obj.insert(String::from("claim_preserved"), JsonValue::from(true));
                obj.insert(String::from("branch"), JsonValue::from(branch));
                obj.insert(String::from("worktree"), JsonValue::from(task_wt));
                let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
                write_out(stdout, &text)?;
            }
            Err(CmdError::domain_raw(format!(
                "{PROGRAM_NAME}: refusing to board {canonical} onto {active_train} (wave_boundary): prerequisite(s) already boarded on active_train: {}\n  Your claim, branch ({branch}), and worktree ({task_wt}) have been preserved.\n  Recovery: run 'git symphony flip-train --concert {concert_id}' to start the next stacked train, then retry merge-to-train (train_ready_to_depart: true).\n",
                blocking_boarded_issues.join(", ")
            )))
        }
        Err(other) => Err(other.into()),
    }
}

fn read_pending_merge(
    git: &GitAdapter,
    reference: &str,
) -> Result<Option<(String, PendingMergeIntent)>, CmdError> {
    let Some(oid) = git.ref_oid(reference)? else {
        return Ok(None);
    };
    // Inspect the same object used for CAS, even if the ref changes meanwhile.
    let raw = git.read_json_payload(&oid)?;
    let intent = PendingMergeIntent::from_json_str(&raw).map_err(|err| {
        CmdError::domain(format!(
            "merge-to-train: invalid pending intent at {oid}: {err}"
        ))
    })?;
    Ok(Some((oid, intent)))
}

#[allow(
    clippy::too_many_arguments,
    reason = "write-ahead merge verification requires exact pre-merge snapshot tuple"
)]
fn execute_or_recover_merge(
    rt: &WorkerRuntime,
    state: &ConcertState,
    canonical: &IssueId,
    branch: &str,
    task_wt: &str,
    train_wt: &Path,
    before_train_sha: &str,
    task_tip_sha: &str,
    pending_ref: &str,
    merge_msg: &str,
) -> Result<(String, Option<String>), CmdError> {
    let pending = read_pending_merge(&rt.git, pending_ref)?;
    // Replace an unlanded intent with one CAS. A failed write must leave the
    // previous intent recoverable. Concurrent Git clients bypassing the
    // concert locks are unsupported.
    let pending_oid = pending.as_ref().map(|(oid, _)| oid.as_str());
    let train_slug = state.active_train.slug.as_str();
    let already_merged = rt
        .git
        .is_ancestor(task_tip_sha, before_train_sha, Some(train_wt))?;

    if let Some((p_oid, intent)) = &pending {
        // A completed boarding removes its intent. A surviving intent may
        // describe a merge that landed before the ledger was persisted.
        if !intent.matches_retry(
            state.concert_id.as_str(),
            train_slug,
            canonical.as_str(),
            branch,
            task_tip_sha,
        ) || intent.schema_version != 1
            || intent.train_branch != state.active_train.branch
            || intent.merge_msg != merge_msg
            || Oid::parse(&intent.before_train_sha).is_err()
            || (!already_merged && intent.before_train_sha != before_train_sha)
        {
            return Err(CmdError::domain(format!(
                "merge-to-train: pending merge {p_oid} does not match this retry of {canonical} on {}. Reconcile the pending intent before boarding.",
                state.active_train.branch
            )));
        }
        if already_merged {
            let recovered = find_unique_recovered_merge(
                &rt.git,
                state,
                train_wt,
                intent,
                task_tip_sha,
                before_train_sha,
            )?.ok_or_else(|| CmdError::domain(format!(
                "merge-to-train: cannot identify a unique merge for {canonical} from pending intent {p_oid}. Preserve both tips (task {task_tip_sha}, train {before_train_sha}) and the intent, then escalate for reconciliation."
            )))?;
            return Ok((recovered, Some(p_oid.clone())));
        }
    }

    if already_merged {
        return Err(build_noop_merge_error(
            canonical,
            branch,
            task_wt,
            &state.active_train.branch,
            task_tip_sha,
            before_train_sha,
        ));
    }

    let intent = PendingMergeIntent {
        schema_version: 1,
        concert_id: state.concert_id.as_str().to_owned(),
        train: train_slug.to_owned(),
        train_branch: state.active_train.branch.clone(),
        issue: canonical.as_str().to_owned(),
        branch: branch.to_owned(),
        before_train_sha: before_train_sha.to_owned(),
        task_tip_sha: task_tip_sha.to_owned(),
        merge_msg: merge_msg.to_owned(),
        created_at: rt.clock.now_iso(),
    };
    let intent_msg = format!(
        "symphony({}): pending merge {canonical} onto {}",
        state.concert_id, state.active_train.branch
    );
    let new_pending_oid = rt.git.ref_write_json_cas(
        pending_ref,
        &intent.to_json().to_pretty_string(),
        pending_oid,
        &intent_msg,
    )?;

    let merge_sha = match rt.git.merge_no_ff(train_wt, task_tip_sha, merge_msg) {
        Ok(sha) => sha,
        Err(GitError::MergeConflict { .. }) => {
            let _ = rt.git.ref_delete_cas(pending_ref, &new_pending_oid);
            return Err(CmdError::domain_raw(format!(
                "{PROGRAM_NAME}: merge conflict boarding {canonical} ({branch}) onto {}\n  Train worktree {} was cleanly restored with git merge --abort.\n  Recovery: merge {} into {branch}, resolve conflicts, re-run tests, and retry merge-to-train (or park).\n",
                state.active_train.branch,
                train_wt.display(),
                state.active_train.branch
            )));
        }
        Err(other) => {
            return Err(other.into());
        }
    };

    verify_two_parent_merge(
        &rt.git,
        train_wt,
        canonical,
        before_train_sha,
        task_tip_sha,
        &merge_sha,
        pending_ref,
        &new_pending_oid,
    )?;

    Ok((merge_sha, Some(new_pending_oid)))
}

fn find_unique_recovered_merge(
    git: &GitAdapter,
    state: &ConcertState,
    train_wt: &Path,
    intent: &PendingMergeIntent,
    task_tip_sha: &str,
    before_train_sha: &str,
) -> Result<Option<String>, GitError> {
    let range = format!("{}..{before_train_sha}", intent.before_train_sha);
    let candidates = git.rev_list_merges(&range, Some(train_wt))?;
    let train_slug = state.active_train.slug.as_str();
    let mut matches = Vec::new();

    for cand in candidates {
        let parents = git.commit_parents(&cand, Some(train_wt))?;
        let subject = git.commit_subject(&cand, Some(train_wt))?;
        let exact_parents = parents.len() == 2
            && parents.first().map(String::as_str) == Some(intent.before_train_sha.as_str())
            && parents.get(1).map(String::as_str) == Some(task_tip_sha);
        if !exact_parents || subject != intent.merge_msg {
            continue;
        }
        let already_in_train = state.train_issues.get(train_slug).is_some_and(|list| {
            list.iter()
                .any(|r| r.merge_sha.as_deref() == Some(cand.as_str()))
        });
        let already_ejected = state.ejected_tasks.iter().any(|e| e.merge_sha == cand);
        if !already_in_train && !already_ejected {
            matches.push(cand);
        }
    }

    Ok(if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    })
}

fn build_noop_merge_error(
    canonical: &IssueId,
    branch: &str,
    task_wt: &str,
    train_branch: &str,
    task_tip_sha: &str,
    before_train_sha: &str,
) -> CmdError {
    let tip10 = short_sha(task_tip_sha);
    let before10 = short_sha(before_train_sha);
    let first_line = if task_tip_sha == before_train_sha {
        format!(
            "{PROGRAM_NAME}: refusing no-op merge-to-train for {canonical}: branch {branch} ({tip10}) is already at train {train_branch} HEAD ({before10}) with no new commits"
        )
    } else {
        format!(
            "{PROGRAM_NAME}: refusing no-op merge-to-train for {canonical}: branch {branch} ({tip10}) is already an ancestor of train {train_branch} ({before10}) with no unboarded commits"
        )
    };
    CmdError::domain_raw(format!(
        "{first_line}\n  Your claim, branch ({branch}), and worktree ({task_wt}) have been preserved (including any uncommitted edits).\n  Recovery: commit your changes on {branch} (or if re-boarding an ejected task, restore its patch in a new commit) and retry merge-to-train.\n"
    ))
}

#[allow(
    clippy::too_many_arguments,
    reason = "defensive merge parent verification needs exact before/tip/result OIDs and intent ref"
)]
fn verify_two_parent_merge(
    git: &GitAdapter,
    train_wt: &Path,
    canonical: &IssueId,
    before_train_sha: &str,
    task_tip_sha: &str,
    merge_sha: &str,
    pending_ref: &str,
    pending_oid: &str,
) -> Result<(), CmdError> {
    let parents = git.commit_parents(merge_sha, Some(train_wt))?;
    let p1 = parents.first().map(String::as_str);
    let p2 = parents.get(1).map(String::as_str);
    let has_third = parents.len() > 2;

    if merge_sha != before_train_sha
        && p1 == Some(before_train_sha)
        && p2 == Some(task_tip_sha)
        && !has_third
    {
        return Ok(());
    }

    if merge_sha != before_train_sha {
        let unwind_target = if p2 == Some(task_tip_sha) && !has_third {
            p1
        } else if p1 == Some(before_train_sha) {
            Some(before_train_sha)
        } else {
            None
        };
        if let Some(target) = unwind_target
            && let Ok(wt_git) = GitAdapter::discover(train_wt, ClockAdapter::system())
            && wt_git
                .ref_update_oid_cas("HEAD", target, Some(merge_sha))
                .is_ok()
        {
            let mut reset_cmd = Command::new("git");
            reset_cmd
                .current_dir(train_wt)
                .args(["read-tree", "--reset", "-u", "HEAD"]);
            GitEnvOverrides::clear_for_other_worktree(&mut reset_cmd);
            let _ = reset_cmd.output();
        }
    }

    let _ = git.ref_delete_cas(pending_ref, pending_oid);
    Err(CmdError::domain(format!(
        "merge-to-train refused for {canonical}: merge did not produce a two-parent commit ({}, {}); got {}",
        short_sha(before_train_sha),
        short_sha(task_tip_sha),
        short_sha(merge_sha)
    )))
}

fn tidy_clean_task_worktree(
    git: &GitAdapter,
    state: &ConcertState,
    task_wt: &str,
) -> Result<(), CmdError> {
    if task_wt.is_empty() {
        return Ok(());
    }
    let wt_path = Path::new(task_wt);
    let managed_root = Path::new(&state.worktrees_dir).join(state.concert_id.as_str());
    if wt_path.is_dir() && is_inside_managed_root(wt_path, &managed_root) {
        let is_clean = git.is_worktree_clean(wt_path).unwrap_or(false);
        if is_clean {
            validate_safe_managed_path(git, wt_path, &managed_root)?;
            let _ = git.worktree_remove(wt_path, WorktreeRemoveMode::Safe);
        }
    }
    Ok(())
}

struct MergeReport<'a> {
    concert_id: &'a str,
    issue: &'a str,
    train: &'a str,
    train_branch: &'a str,
    branch: &'a str,
    merge_sha: &'a str,
    epoch: u64,
    newly_unlocked: &'a [symphony_core::graph::FrontierEntry],
    frontier_remaining: usize,
    withheld_count: usize,
    train_issue_count: usize,
    train_ready_to_depart: bool,
}

fn render_merge_output(
    report: &MergeReport<'_>,
    json_out: bool,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    if json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("merge-to-train"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(report.concert_id),
        );
        obj.insert(String::from("issue"), JsonValue::from(report.issue));
        obj.insert(String::from("train"), JsonValue::from(report.train));
        obj.insert(
            String::from("train_branch"),
            JsonValue::from(report.train_branch),
        );
        obj.insert(String::from("branch"), JsonValue::from(report.branch));
        obj.insert(String::from("merge_sha"), JsonValue::from(report.merge_sha));
        obj.insert(String::from("epoch"), JsonValue::from(report.epoch));
        obj.insert(
            String::from("newly_unlocked"),
            JsonValue::Array(
                report
                    .newly_unlocked
                    .iter()
                    .map(symphony_core::graph::FrontierEntry::to_json)
                    .collect(),
            ),
        );
        obj.insert(
            String::from("frontier_remaining"),
            JsonValue::from(u64::try_from(report.frontier_remaining).unwrap_or(u64::MAX)),
        );
        obj.insert(
            String::from("withheld_count"),
            JsonValue::from(u64::try_from(report.withheld_count).unwrap_or(u64::MAX)),
        );
        obj.insert(
            String::from("train_issue_count"),
            JsonValue::from(u64::try_from(report.train_issue_count).unwrap_or(u64::MAX)),
        );
        obj.insert(
            String::from("train_ready_to_depart"),
            JsonValue::from(report.train_ready_to_depart),
        );
        let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
        write_out(stdout, &text)
    } else {
        let unlocked_str = if report.newly_unlocked.is_empty() {
            String::from("none")
        } else {
            report
                .newly_unlocked
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let text = format!(
            "Boarded {} onto {} at {} (epoch {})\n  train_issue_count:     {}\n  newly_unlocked:        {}\n  frontier_remaining:    {} (withheld: {})\n  train_ready_to_depart: {}\n",
            report.issue,
            report.train_branch,
            short_sha(report.merge_sha),
            report.epoch,
            report.train_issue_count,
            unlocked_str,
            report.frontier_remaining,
            report.withheld_count,
            report.train_ready_to_depart
        );
        write_out(stdout, &text)
    }
}

// ============================================================================
// park
// ============================================================================

fn locked_park(
    rt: &WorkerRuntime,
    opts: &ParkOpts,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), CmdError> {
    let loaded = load_concert(&rt.git, &opts.concert_id)?;
    let (disc_ref, disc_oid, discoveries) = load_discoveries(&rt.git, &opts.concert_id)?;

    let effective_remote = opts.remote.as_deref().or(loaded.state.remote.as_deref());
    let all_claims = list_all_claims(&rt.git, effective_remote)?;
    let canonical = resolve_issue_selector(
        &loaded.dag,
        Some(&loaded.state),
        &all_claims,
        &opts.issue_selector,
    )?;

    let active_claim = find_claim_ref_for_issue(&rt.git, &canonical)?;
    if let Some(claim) = &active_claim
        && claim.payload.concert_id != opts.concert_id.as_str()
    {
        return Err(CmdError::domain(format!(
            "park: issue '{canonical}' is claimed by concert '{}', not '{}'",
            claim.payload.concert_id, opts.concert_id
        )));
    }

    let evidence = match &opts.evidence_file {
        Some(path) => read_capped_evidence(path)?,
        None => None,
    };

    let now = rt.clock.now_iso();
    let transition = apply_park(
        &loaded.state,
        &discoveries,
        &ParkInput {
            issue: canonical.clone(),
            kind: opts.kind,
            reason: opts.reason.clone(),
            evidence,
            active_claim: active_claim.as_ref().map(|c| c.payload.clone()),
            now,
        },
    )?;

    let disc_msg = format!(
        "symphony({}): discovery {} ({}) for {canonical}",
        opts.concert_id, transition.ticket.id, opts.kind
    );
    rt.git.ref_write_json_cas(
        &disc_ref,
        &transition.discoveries.to_json().to_pretty_string(),
        Some(&disc_oid),
        &disc_msg,
    )?;

    let state_msg = format!(
        "symphony({}): park {canonical} epoch={} claimed={}",
        opts.concert_id,
        transition.state.epoch,
        active_claim.is_some()
    );
    rt.git.ref_write_json_cas(
        &loaded.state_ref,
        &transition.state.to_json_pretty(),
        Some(&loaded.state_oid),
        &state_msg,
    )?;

    if let Some(claim) = active_claim {
        rt.git.ref_delete_cas(&claim.reference, &claim.oid)?;
        if let Some(remote) = effective_remote {
            remote_release_claim_and_admission(
                &rt.git,
                remote,
                &claim.reference,
                &claim.oid,
                canonical.as_str(),
                stderr,
            );
        }
    }

    if opts.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("park"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(opts.concert_id.as_str()),
        );
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        obj.insert(String::from("ticket"), transition.ticket.to_json());
        let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
        write_out(stdout, &text)
    } else {
        let text = format!(
            "Parked {canonical} in concert {} (ticket {}, kind {}, epoch {})\n",
            opts.concert_id, transition.ticket.id, opts.kind, transition.state.epoch
        );
        write_out(stdout, &text)
    }
}

fn read_capped_evidence(path: &Path) -> Result<Option<String>, CmdError> {
    let file = File::open(path).map_err(|_| {
        CmdError::usage(format!(
            "park: evidence file not readable: {}",
            path.display()
        ))
    })?;
    let mut buf = Vec::new();
    file.take(MAX_EVIDENCE_BYTES)
        .read_to_end(&mut buf)
        .map_err(|err| CmdError::domain(format!("failed reading evidence file: {err}")))?;
    if buf.is_empty() {
        Ok(None)
    } else {
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }
}

// ============================================================================
// unpark
// ============================================================================

fn locked_unpark(
    rt: &WorkerRuntime,
    opts: &UnparkOpts,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    let loaded = load_concert(&rt.git, &opts.concert_id)?;
    let all_claims = list_all_claims(&rt.git, None)?;
    let canonical = resolve_issue_selector(
        &loaded.dag,
        Some(&loaded.state),
        &all_claims,
        &opts.issue_selector,
    )?;

    let now = rt.clock.now_iso();
    let transition = apply_unpark(
        &loaded.state,
        &UnparkInput {
            issue: canonical.clone(),
            reason: opts.reason.clone(),
            now,
        },
    )?;

    let state_msg = format!(
        "symphony({}): unpark {canonical} epoch={}",
        opts.concert_id, transition.state.epoch
    );
    rt.git.ref_write_json_cas(
        &loaded.state_ref,
        &transition.state.to_json_pretty(),
        Some(&loaded.state_oid),
        &state_msg,
    )?;

    if opts.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("unpark"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(opts.concert_id.as_str()),
        );
        obj.insert(String::from("issue"), JsonValue::from(canonical.as_str()));
        obj.insert(
            String::from("reason"),
            JsonValue::from(opts.reason.as_deref()),
        );
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
        write_out(stdout, &text)
    } else {
        let text = format!(
            "Unparked {canonical} in concert {} (epoch {})\n",
            opts.concert_id, transition.state.epoch
        );
        write_out(stdout, &text)
    }
}

// ============================================================================
// reclaim / unclaim
// ============================================================================

fn locked_reclaim(
    rt: &WorkerRuntime,
    opts: &ReclaimOpts,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), CmdError> {
    let loaded = load_concert(&rt.git, &opts.concert_id)?;
    let effective_remote = opts.remote.as_deref().or(loaded.state.remote.as_deref());
    let all_claims = list_all_claims(&rt.git, effective_remote)?;
    let canonical = resolve_issue_selector(
        &loaded.dag,
        Some(&loaded.state),
        &all_claims,
        &opts.issue_selector,
    )?;

    let active_claim = find_claim_ref_for_issue(&rt.git, &canonical)?
        .ok_or_else(|| CmdError::domain(format!("reclaim: issue '{canonical}' is not claimed")))?;

    if active_claim.payload.concert_id != opts.concert_id.as_str() {
        return Err(CmdError::domain(format!(
            "reclaim: issue '{canonical}' belongs to concert '{}', not '{}'",
            active_claim.payload.concert_id, opts.concert_id
        )));
    }

    let issue_id = if active_claim.payload.issue.is_empty() {
        canonical.as_str().to_owned()
    } else {
        active_claim.payload.issue.clone()
    };
    let branch = active_claim.payload.branch.clone();
    remove_reclaimed_worktree(
        &rt.git,
        &loaded.state,
        &active_claim.payload.worktree,
        opts.force,
    )?;

    let now = rt.clock.now_iso();
    let mut reclaim_payload = active_claim.payload.clone();
    if reclaim_payload.issue.is_empty() {
        reclaim_payload.issue.clone_from(&issue_id);
    }
    let transition = apply_reclaim(
        &loaded.state,
        &ReclaimInput {
            claim: reclaim_payload,
            reason: opts.reason.clone(),
            now,
        },
    )?;

    rt.git
        .ref_delete_cas(&active_claim.reference, &active_claim.oid)?;
    let state_msg = format!(
        "symphony({}): reclaim {canonical} epoch={}",
        opts.concert_id, transition.state.epoch
    );
    rt.git.ref_write_json_cas(
        &loaded.state_ref,
        &transition.state.to_json_pretty(),
        Some(&loaded.state_oid),
        &state_msg,
    )?;

    if let Some(remote) = effective_remote {
        remote_release_claim_and_admission(
            &rt.git,
            remote,
            &active_claim.reference,
            &active_claim.oid,
            &issue_id,
            stderr,
        );
    }

    let branch_preserved = !branch.is_empty() && rt.git.branch_exists(&branch)?;
    render_reclaim_output(
        opts,
        &issue_id,
        &branch,
        branch_preserved,
        transition.state.epoch,
        stdout,
    )
}

fn remove_reclaimed_worktree(
    git: &GitAdapter,
    state: &ConcertState,
    wt: &str,
    force: bool,
) -> Result<(), CmdError> {
    let managed_root = Path::new(&state.worktrees_dir).join(state.concert_id.as_str());
    if !wt.is_empty() {
        let wt_path = Path::new(wt);
        if wt_path.is_dir() {
            let is_clean = git.is_worktree_clean(wt_path).unwrap_or(true);
            if !is_clean && !force {
                return Err(CmdError::domain(format!(
                    "reclaim: worktree {wt} has uncommitted changes; commit/stash them or pass --force"
                )));
            }
            if is_inside_managed_root(wt_path, &managed_root) {
                validate_safe_managed_path(git, wt_path, &managed_root)?;
                let mode = if force {
                    WorktreeRemoveMode::Force
                } else {
                    WorktreeRemoveMode::Safe
                };
                git.worktree_remove(wt_path, mode)?;
            }
        }
    }
    let _ = git.worktree_prune();
    Ok(())
}

fn render_reclaim_output(
    opts: &ReclaimOpts,
    issue_id: &str,
    branch: &str,
    branch_preserved: bool,
    epoch: u64,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    if opts.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("reclaim"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(opts.concert_id.as_str()),
        );
        obj.insert(String::from("issue"), JsonValue::from(issue_id));
        obj.insert(String::from("branch"), JsonValue::from(branch));
        obj.insert(
            String::from("branch_preserved"),
            JsonValue::from(branch_preserved),
        );
        obj.insert(
            String::from("reason"),
            JsonValue::from(opts.reason.as_deref()),
        );
        obj.insert(String::from("epoch"), JsonValue::from(epoch));
        let text = format!("{}\n", JsonValue::Object(obj).to_pretty_string());
        write_out(stdout, &text)
    } else {
        let text = format!(
            "Reclaimed {issue_id} in concert {} (epoch {epoch}, branch {branch} preserved={branch_preserved})\n",
            opts.concert_id
        );
        write_out(stdout, &text)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use symphony_core::state::parse_positive_train_limit;

    use super::is_inside_managed_root;

    #[test]
    fn parse_positive_train_limit_rejects_zero_and_leading_zeros() {
        assert!(parse_positive_train_limit("--train-max", "0").is_err());
        assert!(parse_positive_train_limit("--train-max", "01").is_err());
        assert!(parse_positive_train_limit("--train-max", "abc").is_err());
        assert_eq!(parse_positive_train_limit("--train-max", "5").ok(), Some(5));
    }

    #[test]
    fn is_inside_managed_root_rejects_traversal_and_equal_path() {
        let root = Path::new("/tmp/wt/c1");
        assert!(is_inside_managed_root(Path::new("/tmp/wt/c1/task1"), root));
        assert!(!is_inside_managed_root(root, root));
        assert!(!is_inside_managed_root(Path::new("/tmp/wt/c1/../c2"), root));
    }
}
