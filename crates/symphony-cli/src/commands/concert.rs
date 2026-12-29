//! Concert lifecycle CLI subcommands: `init`, `status`, `frontier`, `resume`,
//! `refresh-dag`, `sync`, and `cleanup`.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use symphony_core::error::{CoreError, DomainError, UsageError};
use symphony_core::graph::{
    AdmissionPolicy, FrontierContext, FrontierDetails, FrontierEntry, WithheldEntry,
    build_admission_from_dag_only, compute_frontier_details, extract_plan_admission,
    resolve_execution_repo,
};
use symphony_core::json::{JsonObject, JsonValue, parse_json};
use symphony_core::metadata::PROGRAM_NAME;
use symphony_core::model::identifiers::{
    normalize_issue_key, parse_max_in_flight_trains, parse_semaphore_capacity,
};
use symphony_core::model::{
    ClaimPayload, ConcertId, ConcertState, DEFAULT_MAX_IN_FLIGHT_TRAINS, DEFAULT_TRAIN_MAX_ISSUES,
    DagAdmission, DagContainer, DiscoveriesContainer, DiscoveryStatus, DiscoveryTicket,
    EjectedTaskRecord, EjectionHold, IssueSelector, Oid, RepoSlug, ReviewPolicy, TaskaliskDag,
    TrainInfo, TrainIssueRecord, TrainLimits, TrainReviewRecord, TrainReviewStatus, TrainSlug,
};
use symphony_core::state::compute_train_review_status;
use symphony_core::state::concert::{
    BoardedIssueSpec, InitInput, InitTransition, RefreshDagInput, RefreshDagTransition,
    apply_refresh_dag, init_concert,
};
use symphony_core::state::parse_positive_train_limit;

use crate::adapters::{
    ClockAdapter, ClockError, EXIT_DOMAIN, EXIT_USAGE_OR_ENV, GitAdapter, GitError, LockAdapter,
    LockConfig, LockError, LockRequest, RemoteCasUpdate, TaskaliskAdapter, TaskaliskError,
    TaskaliskPlanRequest, WorktreeAddSpec, WorktreeRemoveMode,
};

const INIT_USAGE: &str = "\
usage: git symphony init --concert <id> [--roadmap <ref> | --dag-file <path> [--plan-file <path>]]
                         [--repo <owner/repo>] [--sem-capacity <name>=<n>]... [--allow-unadmitted-dag]
                         [--worktrees <dir>] [--base <branch>] [--train <slug>]
                         [--max-in-flight-trains <n>] [--adopt-train <branch>] [--boarded <csv>]
                         [--verify-cmd <cmd>] [--remote <name>]
                         [--train-max-issues <n>] [--train-max-files <n>] [--train-max-lines <n>]
                         [--require-review <reviewer>]... [--no-review-gate] [--json]
";
const STATUS_USAGE: &str = "usage: git symphony status --concert <id> [--json]\n";
const FRONTIER_USAGE: &str = "usage: git symphony frontier --concert <id> [--json]\n";
const RESUME_USAGE: &str =
    "usage: git symphony resume --concert <id> [--worktrees <dir>] [--json]\n";
const REFRESH_DAG_USAGE: &str = "usage: git symphony refresh-dag --concert <id> [--roadmap <ref> | --dag-file <path> [--plan-file <path>]] [--repo <owner/repo>] [--sem-capacity <name>=<n>]... [--allow-unadmitted-dag] [--json]\n";
const SYNC_USAGE: &str = "usage: git symphony sync --concert <id> [--remote <name>] [--direction both|push|pull] [--json]\n";
const CLEANUP_USAGE: &str = "usage: git symphony cleanup --concert <id> [--force] [--json]\n";

/// Dispatches a concert lifecycle subcommand (`init`, `status`, `frontier`, `resume`,
/// `refresh-dag`, `sync`, `cleanup`) and writes output to `stdout` / `stderr`.
pub fn run_command<Out: Write, Err: Write>(
    cmd: &str,
    args: &[String],
    stdout: &mut Out,
    stderr: &mut Err,
) -> ExitCode {
    let result = match cmd {
        "init" => cmd_init(args, stdout),
        "status" => cmd_status(args, stdout),
        "frontier" => cmd_frontier(args, stdout),
        "resume" => cmd_resume(args, stdout),
        "refresh-dag" => cmd_refresh_dag(args, stdout),
        "sync" => cmd_sync(args, stdout),
        "cleanup" => cmd_cleanup(args, stdout),
        other => Err(CmdError::usage(format!(
            "unknown command: {other} (run 'git symphony --help')"
        ))),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(stderr, "{PROGRAM_NAME}: {}", err.message);
            ExitCode::from(err.code)
        }
    }
}

#[derive(Debug)]
struct CmdError {
    code: u8,
    message: String,
}

impl CmdError {
    fn domain(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_DOMAIN,
            message: message.into(),
        }
    }

    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_USAGE_OR_ENV,
            message: message.into(),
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
            code,
            message: err.to_string(),
        }
    }
}

impl From<UsageError> for CmdError {
    fn from(err: UsageError) -> Self {
        Self::usage(err.to_string())
    }
}

impl From<DomainError> for CmdError {
    fn from(err: DomainError) -> Self {
        Self::domain(err.to_string())
    }
}

impl From<ClockError> for CmdError {
    fn from(err: ClockError) -> Self {
        Self {
            code: err.exit_code(),
            message: err.to_string(),
        }
    }
}

impl From<LockError> for CmdError {
    fn from(err: LockError) -> Self {
        Self {
            code: err.exit_code(),
            message: err.to_string(),
        }
    }
}

impl From<TaskaliskError> for CmdError {
    fn from(err: TaskaliskError) -> Self {
        Self {
            code: err.exit_code(),
            message: err.to_string(),
        }
    }
}

impl From<GitError> for CmdError {
    fn from(err: GitError) -> Self {
        match &err {
            GitError::CasConflict {
                reference,
                expected_oid,
                ..
            } => Self::domain(format!(
                "atomic CAS update failed for {reference} (expected {expected_oid})"
            )),
            _ => Self {
                code: err.exit_code(),
                message: err.to_string(),
            },
        }
    }
}

struct Runtime {
    git: GitAdapter,
    locks: LockAdapter,
    clock: ClockAdapter,
}

impl Runtime {
    fn open() -> Result<Self, CmdError> {
        let cwd = env::current_dir().map_err(|err| {
            CmdError::domain(format!("cannot determine working directory: {err}"))
        })?;
        let lock_cfg = LockConfig::from_env()?;
        let locks = LockAdapter::new(&cwd, lock_cfg);
        locks.check_available()?;
        let clock = ClockAdapter::from_env()?;
        let git = GitAdapter::discover(&cwd, clock.clone())?;
        Ok(Self { git, locks, clock })
    }

    /// Opens the runtime bound to the stable main repository root (or common git dir for a bare
    /// repo) and moves the process cwd there before taking `git-locks`.
    ///
    /// Used by `cleanup` because it removes concert worktrees that may contain the caller's cwd.
    fn open_stable() -> Result<Self, CmdError> {
        let cwd = env::current_dir().map_err(|err| {
            CmdError::domain(format!("cannot determine working directory: {err}"))
        })?;
        let lock_cfg = LockConfig::from_env()?;
        LockAdapter::new(&cwd, lock_cfg.clone()).check_available()?;
        let clock = ClockAdapter::from_env()?;
        let git = GitAdapter::discover(&cwd, clock.clone())?.into_stable_root()?;
        let stable_root = git.repo_dir().to_path_buf();
        env::set_current_dir(&stable_root).map_err(|err| {
            CmdError::domain(format!(
                "cannot enter repository root {}: {err}",
                stable_root.display()
            ))
        })?;
        let locks = LockAdapter::new(&stable_root, lock_cfg).with_git_env(git.git_env().clone());
        Ok(Self { git, locks, clock })
    }
}

fn next_opt_value<'a>(opt: &str, args: &'a [String], idx: &mut usize) -> Result<&'a str, CmdError> {
    let next = idx.saturating_add(1);
    let Some(val) = args.get(next) else {
        return Err(CmdError::usage(format!("option {opt} requires a value")));
    };
    *idx = next.saturating_add(1);
    Ok(val.as_str())
}

fn write_text<Out: Write>(stdout: &mut Out, text: &str) -> Result<(), CmdError> {
    stdout
        .write_all(text.as_bytes())
        .map_err(|err| CmdError::domain(format!("failed to write stdout: {err}")))
}

fn write_json_out<Out: Write>(stdout: &mut Out, value: &JsonValue) -> Result<(), CmdError> {
    let mut rendered = value.to_pretty_string();
    rendered.push('\n');
    write_text(stdout, &rendered)
}

fn resolve_abs_dir(raw: &str) -> Result<String, CmdError> {
    let raw_path = Path::new(raw);
    let mut current = if raw_path.is_absolute() {
        PathBuf::new()
    } else {
        let cwd = env::current_dir().map_err(|err| {
            CmdError::domain(format!("cannot determine working directory: {err}"))
        })?;
        fs::canonicalize(&cwd).unwrap_or(cwd)
    };

    for comp in raw_path.components() {
        match comp {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(seg) => {
                current.push(seg);
                if let Ok(canon) = fs::canonicalize(&current) {
                    current = canon;
                }
            }
            Component::ParentDir => {
                if let Ok(canon) = fs::canonicalize(&current) {
                    current = canon;
                }
                current.pop();
            }
        }
    }

    if let Ok(canon) = fs::canonicalize(&current) {
        current = canon;
    }

    let rendered = current.to_string_lossy();
    let trimmed = rendered.trim_end_matches('/');
    if trimmed.is_empty() {
        Ok(String::from("/"))
    } else {
        Ok(trimmed.to_owned())
    }
}

fn default_worktrees_dir(git: &GitAdapter) -> Result<String, CmdError> {
    let main_root = git.repo_main_root()?;
    let parent = main_root
        .parent()
        .ok_or_else(|| CmdError::usage("cannot determine parent directory of repository root"))?;
    let base = main_root
        .file_name()
        .ok_or_else(|| CmdError::usage("cannot determine repository root name"))?;
    Ok(format!(
        "{}/{}-symphony-worktrees",
        parent.display(),
        base.to_string_lossy()
    ))
}

fn validate_safe_managed_path(
    target: &str,
    allowed_root: &str,
    main_root: &Path,
) -> Result<(), CmdError> {
    let home = env::var("HOME").ok();
    let home_canon = home
        .as_deref()
        .and_then(|h| fs::canonicalize(h).ok())
        .map(|p| p.to_string_lossy().into_owned());
    let main_str = main_root.to_string_lossy();
    let is_forbidden = |p: &str| {
        p.is_empty()
            || p == "/"
            || home.as_deref() == Some(p)
            || home_canon.as_deref() == Some(p)
            || p == main_str.as_ref()
    };
    if is_forbidden(target) {
        return Err(CmdError::usage(format!(
            "refusing unsafe path operation on: {target}"
        )));
    }
    if is_forbidden(allowed_root) {
        return Err(CmdError::usage(format!(
            "refusing unsafe managed root: {allowed_root}"
        )));
    }
    if Path::new(target)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(CmdError::usage(format!(
            "refusing unsafe path with parent traversal: {target}"
        )));
    }
    let norm_root = allowed_root.trim_end_matches('/');
    let prefix = format!("{norm_root}/");
    if target != norm_root && !target.starts_with(&prefix) {
        return Err(CmdError::usage(format!(
            "path {target} is outside managed directory {norm_root}"
        )));
    }
    Ok(())
}

fn read_state_required(git: &GitAdapter, concert_id: &ConcertId) -> Result<ConcertState, CmdError> {
    let state_ref = concert_id.state_ref();
    let Some(raw) = git.ref_read_json(&state_ref)? else {
        return Err(CmdError::domain(format!(
            "concert '{concert_id}' not found"
        )));
    };
    Ok(ConcertState::from_json_str(&raw)?)
}

fn read_dag_required(git: &GitAdapter, concert_id: &ConcertId) -> Result<DagContainer, CmdError> {
    let dag_ref = concert_id.dag_ref();
    let Some(raw) = git.ref_read_json(&dag_ref)? else {
        return Err(CmdError::domain(format!(
            "dag ref missing for concert '{concert_id}'"
        )));
    };
    Ok(DagContainer::from_json_str(&raw)?)
}

fn read_discoveries_required(
    git: &GitAdapter,
    concert_id: &ConcertId,
) -> Result<DiscoveriesContainer, CmdError> {
    let disc_ref = concert_id.discoveries_ref();
    let Some(raw) = git.ref_read_json(&disc_ref)? else {
        return Err(CmdError::domain(format!(
            "discoveries ref missing for concert '{concert_id}'"
        )));
    };
    Ok(DiscoveriesContainer::from_json_str(&raw)?)
}

fn list_all_claims(
    git: &GitAdapter,
    remote_filter: Option<&str>,
) -> Result<Vec<ClaimPayload>, CmdError> {
    let remote_prefix = remote_filter
        .filter(|r| !r.is_empty())
        .map(|r| format!("refs/symphony/remote/{r}/claims/"));
    let mut prefixes = vec!["refs/symphony/claims/"];
    if let Some(ref rp) = remote_prefix {
        prefixes.push(rp.as_str());
    }

    let entries = git.list_ref_json_entries(&prefixes)?;
    let mut dedup: BTreeMap<String, ClaimPayload> = BTreeMap::new();
    for entry in entries {
        let mut claim = ClaimPayload::from_json_str(&entry.payload_json)?;
        claim.claim_ref = Some(entry.reference);
        let key = claim.dedup_key();
        dedup.entry(key).or_insert(claim);
    }
    Ok(dedup.into_values().collect())
}

fn list_local_claims(git: &GitAdapter) -> Result<Vec<ClaimPayload>, CmdError> {
    let entries = git.list_ref_json_entries(&["refs/symphony/claims/"])?;
    let mut claims = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut claim = ClaimPayload::from_json_str(&entry.payload_json)?;
        claim.claim_ref = Some(entry.reference);
        claims.push(claim);
    }
    Ok(claims)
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
                if let Some(s) = item.as_str() {
                    merged.insert(s.to_owned());
                }
            }
        }
    }
    Ok(merged.into_iter().collect())
}

struct LoadedDag {
    dag: TaskaliskDag,
    admission: DagAdmission,
    source_kind: String,
    receipt: Option<String>,
}

struct DagLoadArgs<'a> {
    cmd_name: &'a str,
    roadmap: Option<&'a str>,
    dag_file: Option<&'a str>,
    plan_file: Option<&'a str>,
    explicit_repo: Option<&'a RepoSlug>,
    existing_repo: Option<&'a RepoSlug>,
    sem_capacities: &'a BTreeMap<String, u64>,
    allow_unadmitted: bool,
}

fn load_dag_and_admission(git: &GitAdapter, args: &DagLoadArgs<'_>) -> Result<LoadedDag, CmdError> {
    if let Some(dag_path) = args.dag_file {
        let dag_raw = fs::read_to_string(dag_path).map_err(|_| {
            CmdError::usage(format!(
                "{}: dag file not readable: {dag_path}",
                args.cmd_name
            ))
        })?;
        let dag = TaskaliskDag::from_json_str(&dag_raw)?;
        let exec_repo = resolve_execution_repo(&dag, args.explicit_repo, args.existing_repo)?;
        let (admission, source_kind) = if let Some(plan_path) = args.plan_file {
            let plan_raw = fs::read_to_string(plan_path).map_err(|_| {
                CmdError::usage(format!(
                    "{}: plan file not readable: {plan_path}",
                    args.cmd_name
                ))
            })?;
            let adm =
                extract_plan_admission(&plan_raw, &dag, args.sem_capacities, exec_repo.as_ref())?;
            (adm, String::from("dag-file+plan"))
        } else {
            let policy = if args.allow_unadmitted {
                AdmissionPolicy::AllowUnadmitted
            } else {
                AdmissionPolicy::Strict
            };
            let adm = build_admission_from_dag_only(&dag, args.sem_capacities, policy);
            (adm, String::from("dag-file"))
        };
        return Ok(LoadedDag {
            dag,
            admission,
            source_kind,
            receipt: None,
        });
    }

    let taskalisk = TaskaliskAdapter::new(git.repo_dir());
    let plan_out = taskalisk.run_plan(&TaskaliskPlanRequest {
        roadmap: args.roadmap.map(str::to_owned),
        sem_capacities: args.sem_capacities.clone(),
    })?;
    let dag = TaskaliskDag::from_json_str(&plan_out.dag_json)?;
    let exec_repo = resolve_execution_repo(&dag, args.explicit_repo, args.existing_repo)?;
    let plan_ndjson = plan_out.ndjson_lines.join("\n");
    let admission =
        extract_plan_admission(&plan_ndjson, &dag, args.sem_capacities, exec_repo.as_ref())?;
    let receipt = plan_out
        .receipt_path
        .map(|p| p.to_string_lossy().into_owned());
    Ok(LoadedDag {
        dag,
        admission,
        source_kind: String::from("taskalisk"),
        receipt,
    })
}

fn validate_dag_plan_file_args(
    cmd_name: &str,
    dag_file: Option<&str>,
    plan_file: Option<&str>,
) -> Result<(), CmdError> {
    if let Some(df) = dag_file
        && fs::File::open(df).is_err()
    {
        return Err(CmdError::usage(format!(
            "{cmd_name}: dag file not readable: {df}"
        )));
    }
    if plan_file.is_some() && dag_file.is_none() {
        return Err(CmdError::usage(format!(
            "{cmd_name}: --plan-file requires --dag-file"
        )));
    }
    if let Some(pf) = plan_file
        && fs::File::open(pf).is_err()
    {
        return Err(CmdError::usage(format!(
            "{cmd_name}: plan file not readable: {pf}"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// init
// ---------------------------------------------------------------------------

struct InitArgs {
    concert_id: ConcertId,
    roadmap: Option<String>,
    dag_file: Option<String>,
    plan_file: Option<String>,
    explicit_repo: Option<RepoSlug>,
    sem_capacities: BTreeMap<String, u64>,
    allow_unadmitted: bool,
    worktrees_dir: Option<String>,
    base_branch: Option<String>,
    train_slug: Option<TrainSlug>,
    remote: Option<String>,
    adopt_train: Option<String>,
    boarded_csv: Option<String>,
    verify_cmd: Option<String>,
    train_limits: TrainLimits,
    review_policy: ReviewPolicy,
    json_out: bool,
}

#[derive(Default)]
struct RawInitOpts {
    concert_raw: Option<String>,
    roadmap: Option<String>,
    dag_file: Option<String>,
    plan_file: Option<String>,
    explicit_repo_raw: Option<String>,
    sem_capacities: BTreeMap<String, u64>,
    allow_unadmitted: bool,
    worktrees_dir: Option<String>,
    base_branch: Option<String>,
    train_slug_raw: Option<String>,
    max_in_flight_trains: Option<u64>,
    remote: Option<String>,
    adopt_train: Option<String>,
    boarded_csv: Option<String>,
    verify_cmd_raw: Option<String>,
    train_max_issues_raw: Option<String>,
    train_max_files_raw: Option<String>,
    train_max_lines_raw: Option<String>,
    required_reviewers: Vec<String>,
    no_review_gate: bool,
    json_out: bool,
}

enum ParseOutcome<T> {
    Help(&'static str),
    Args(T),
}

fn parse_init_args(args: &[String]) -> Result<ParseOutcome<InitArgs>, CmdError> {
    let mut raw = RawInitOpts::default();
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => raw.concert_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--roadmap" => raw.roadmap = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--dag-file" => raw.dag_file = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--plan-file" => raw.plan_file = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--repo" => {
                raw.explicit_repo_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--sem-capacity" => {
                let (name, cap) = parse_semaphore_capacity(next_opt_value(arg, args, &mut idx)?)?;
                raw.sem_capacities.insert(name, cap);
            }
            "--allow-unadmitted-dag" => {
                raw.allow_unadmitted = true;
                idx = idx.saturating_add(1);
            }
            "--worktrees" => {
                raw.worktrees_dir = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--base" => raw.base_branch = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--train" => raw.train_slug_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--max-in-flight-trains" => {
                let val = next_opt_value(arg, args, &mut idx)?;
                raw.max_in_flight_trains = Some(parse_max_in_flight_trains(val)?);
            }
            "--remote" => raw.remote = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--adopt-train" => {
                raw.adopt_train = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--boarded" => raw.boarded_csv = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--verify-cmd" => {
                raw.verify_cmd_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--train-max-issues" => {
                raw.train_max_issues_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--train-max-files" => {
                raw.train_max_files_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--train-max-lines" => {
                raw.train_max_lines_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--require-review" => {
                raw.required_reviewers
                    .push(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--no-review-gate" => {
                raw.no_review_gate = true;
                idx = idx.saturating_add(1);
            }
            "--json" => {
                raw.json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(ParseOutcome::Help(INIT_USAGE)),
            other => return Err(CmdError::usage(format!("init: unknown option: {other}"))),
        }
    }
    finalize_init_args(raw).map(ParseOutcome::Args)
}

fn finalize_init_args(raw: RawInitOpts) -> Result<InitArgs, CmdError> {
    let Some(cid_str) = raw.concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("init: --concert is required"));
    };
    let concert_id = ConcertId::parse(&cid_str)?;
    let train_slug = raw
        .train_slug_raw
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(TrainSlug::parse)
        .transpose()?;
    let explicit_repo = raw
        .explicit_repo_raw
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(RepoSlug::parse)
        .transpose()?;
    validate_dag_plan_file_args("init", raw.dag_file.as_deref(), raw.plan_file.as_deref())?;
    let verify_cmd = match raw.verify_cmd_raw {
        Some(cmd) if cmd.trim().is_empty() => {
            return Err(CmdError::usage("init: --verify-cmd must not be empty"));
        }
        Some(cmd) => Some(cmd),
        None => None,
    };
    let train_limits = resolve_init_train_limits(
        raw.train_max_issues_raw.as_deref(),
        raw.train_max_files_raw.as_deref(),
        raw.train_max_lines_raw.as_deref(),
        raw.max_in_flight_trains,
    )?;
    let review_policy = resolve_init_review_policy(raw.no_review_gate, raw.required_reviewers)?;

    Ok(InitArgs {
        concert_id,
        roadmap: raw.roadmap,
        dag_file: raw.dag_file,
        plan_file: raw.plan_file,
        explicit_repo,
        sem_capacities: raw.sem_capacities,
        allow_unadmitted: raw.allow_unadmitted,
        worktrees_dir: raw.worktrees_dir,
        base_branch: raw.base_branch,
        train_slug,
        remote: raw.remote,
        adopt_train: raw.adopt_train,
        boarded_csv: raw.boarded_csv,
        verify_cmd,
        train_limits,
        review_policy,
        json_out: raw.json_out,
    })
}

fn resolve_init_review_policy(
    no_review_gate: bool,
    required_reviewers: Vec<String>,
) -> Result<ReviewPolicy, CmdError> {
    if no_review_gate {
        if !required_reviewers.is_empty() {
            return Err(CmdError::usage(
                "init: --no-review-gate cannot be combined with --require-review",
            ));
        }
        return Ok(ReviewPolicy::disabled());
    }
    if required_reviewers.is_empty() {
        return Ok(ReviewPolicy::default());
    }
    Ok(ReviewPolicy::requiring(required_reviewers)?)
}

fn resolve_init_train_limits(
    max_issues_raw: Option<&str>,
    max_files_raw: Option<&str>,
    max_lines_raw: Option<&str>,
    max_in_flight_trains: Option<u64>,
) -> Result<TrainLimits, CmdError> {
    let max_issues = match max_issues_raw {
        Some(raw) => parse_positive_train_limit("--train-max-issues", raw)?,
        None => match env::var("SYMPHONY_TRAIN_MAX")
            .ok()
            .filter(|v| !v.is_empty())
        {
            Some(env_raw) => parse_positive_train_limit("SYMPHONY_TRAIN_MAX", &env_raw)?,
            None => DEFAULT_TRAIN_MAX_ISSUES,
        },
    };
    let max_files = max_files_raw
        .map(|raw| parse_positive_train_limit("--train-max-files", raw))
        .transpose()?;
    let max_lines = max_lines_raw
        .map(|raw| parse_positive_train_limit("--train-max-lines", raw))
        .transpose()?;
    let limits = TrainLimits::new(max_issues, max_files, max_lines)?;
    Ok(limits
        .with_max_in_flight_trains(max_in_flight_trains.unwrap_or(DEFAULT_MAX_IN_FLIGHT_TRAINS))?)
}

struct InitRollbackGuard<'a> {
    git: &'a GitAdapter,
    committed: bool,
    dag_ref: Option<(String, String)>,
    disc_ref: Option<(String, String)>,
    state_ref: Option<(String, String)>,
    worktree: Option<PathBuf>,
    branch: Option<String>,
    concert_dir: Option<PathBuf>,
}

impl<'a> InitRollbackGuard<'a> {
    const fn new(git: &'a GitAdapter) -> Self {
        Self {
            git,
            committed: false,
            dag_ref: None,
            disc_ref: None,
            state_ref: None,
            worktree: None,
            branch: None,
            concert_dir: None,
        }
    }

    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for InitRollbackGuard<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for (ref_name, oid) in [&self.state_ref, &self.disc_ref, &self.dag_ref]
            .into_iter()
            .flatten()
        {
            let _ = self.git.ref_delete_cas(ref_name, oid);
        }
        if let Some(wt_path) = &self.worktree {
            if wt_path.is_dir() {
                let _ = self.git.worktree_remove(wt_path, WorktreeRemoveMode::Force);
                let _ = fs::remove_dir(wt_path);
            }
            let _ = self.git.worktree_prune();
        }
        if let Some(branch) = &self.branch
            && self.git.branch_exists(branch).unwrap_or(false)
        {
            let _ = self.git.delete_branch_force(branch);
        }
        if let Some(dir) = &self.concert_dir
            && dir.is_dir()
        {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn parse_boarded_specs(
    git: &GitAdapter,
    boarded_csv: Option<&str>,
    adopt_train: Option<&str>,
) -> Result<Vec<BoardedIssueSpec>, CmdError> {
    let Some(csv) = boarded_csv.filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut specs = Vec::new();
    for tok in csv.split(',') {
        let trimmed = tok.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (sel_part, merge_sha) = if let Some((left, right)) = trimmed.split_once('=') {
            if left.is_empty() || right.is_empty() {
                return Err(CmdError::usage(format!(
                    "init: invalid --boarded entry '{trimmed}' (expected <issue> or <issue>=<merge_sha>)"
                )));
            }
            let Some(adopt_branch) = adopt_train.filter(|s| !s.is_empty()) else {
                return Err(CmdError::usage(
                    "init: --boarded <issue>=<merge_sha> requires --adopt-train",
                ));
            };
            let full_sha = git.resolve_commit(right, None).map_err(|_| {
                CmdError::domain(format!(
                    "init: --boarded merge SHA '{right}' for '{left}' is not a valid commit"
                ))
            })?;
            let parents = git.commit_parents(&full_sha, None)?;
            if parents.len() < 2 {
                return Err(CmdError::domain(format!(
                    "init: --boarded commit '{right}' for '{left}' is not a merge commit"
                )));
            }
            let adopt_ref = format!("refs/heads/{adopt_branch}");
            if !git.is_ancestor(&full_sha, &adopt_ref, None)? {
                return Err(CmdError::domain(format!(
                    "init: --boarded merge SHA '{right}' for '{left}' is not an ancestor of {adopt_branch}"
                )));
            }
            (left, Some(Oid::parse(&full_sha)?))
        } else {
            (trimmed, None)
        };
        let selector = IssueSelector::parse(sel_part)?;
        specs.push(BoardedIssueSpec {
            selector,
            merge_sha,
        });
    }
    Ok(specs)
}

struct TrainSetup {
    slug: TrainSlug,
    branch: String,
    worktree: String,
    adopted: bool,
    need_wt_create: bool,
}

fn resolve_init_train(
    git: &GitAdapter,
    args: &InitArgs,
    worktrees_dir: &str,
) -> Result<TrainSetup, CmdError> {
    if let Some(adopt_branch) = args.adopt_train.as_deref().filter(|s| !s.is_empty()) {
        let slug = if let Some(s) = &args.train_slug {
            s.clone()
        } else {
            let derived = adopt_branch.rsplit('/').next().unwrap_or(adopt_branch);
            TrainSlug::parse(derived)?
        };
        if let Some(existing_wt) = git.find_worktree_for_branch(adopt_branch)? {
            return Ok(TrainSetup {
                slug,
                branch: adopt_branch.to_owned(),
                worktree: existing_wt.to_string_lossy().into_owned(),
                adopted: true,
                need_wt_create: false,
            });
        }
        let worktree = slug.worktree_path(worktrees_dir, &args.concert_id);
        return Ok(TrainSetup {
            slug,
            branch: adopt_branch.to_owned(),
            worktree,
            adopted: true,
            need_wt_create: true,
        });
    }

    let slug = match &args.train_slug {
        Some(s) => s.clone(),
        None => TrainSlug::parse("a")?,
    };
    let branch = slug.branch_name(&args.concert_id);
    if git.branch_exists(&branch)? {
        return Err(CmdError::domain(format!(
            "init: train branch already exists: {branch}"
        )));
    }
    let worktree = slug.worktree_path(worktrees_dir, &args.concert_id);
    Ok(TrainSetup {
        slug,
        branch,
        worktree,
        adopted: false,
        need_wt_create: true,
    })
}

fn cmd_init<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_init_args(raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let rt = Runtime::open()?;
    let worktrees_dir = match &args.worktrees_dir {
        Some(dir) => resolve_abs_dir(dir)?,
        None => default_worktrees_dir(&rt.git)?,
    };
    let base_branch = match &args.base_branch {
        Some(b) if !b.is_empty() => b.clone(),
        _ => rt.git.default_base_branch()?,
    };

    let lock_req = LockRequest {
        note: format!("init concert {}", args.concert_id),
        keys: vec![
            String::from(".git/"),
            format!("symphony/concerts/{}/state", args.concert_id),
            format!("symphony/concerts/{}/dag", args.concert_id),
            format!("symphony/concerts/{}/discoveries", args.concert_id),
        ],
    };

    rt.locks.with_lock(&lock_req, |_guard| {
        execute_locked_init(&rt, &args, &worktrees_dir, &base_branch, stdout)
    })??;
    Ok(())
}

fn execute_locked_init<Out: Write>(
    rt: &Runtime,
    args: &InitArgs,
    worktrees_dir: &str,
    base_branch: &str,
    stdout: &mut Out,
) -> Result<(), CmdError> {
    let state_ref = args.concert_id.state_ref();
    if rt.git.ref_exists(&state_ref)? {
        return Err(CmdError::domain(format!(
            "concert '{}' already exists (use 'resume' or 'cleanup' first)",
            args.concert_id
        )));
    }

    let loaded = load_dag_and_admission(
        &rt.git,
        &DagLoadArgs {
            cmd_name: "init",
            roadmap: args.roadmap.as_deref(),
            dag_file: args.dag_file.as_deref(),
            plan_file: args.plan_file.as_deref(),
            explicit_repo: args.explicit_repo.as_ref(),
            existing_repo: None,
            sem_capacities: &args.sem_capacities,
            allow_unadmitted: args.allow_unadmitted,
        },
    )?;

    if let Some(adopt_branch) = args.adopt_train.as_deref().filter(|s| !s.is_empty())
        && !rt.git.branch_exists(adopt_branch)?
    {
        return Err(CmdError::domain(format!(
            "init: --adopt-train branch does not exist locally: {adopt_branch}"
        )));
    }

    let boarded = parse_boarded_specs(
        &rt.git,
        args.boarded_csv.as_deref(),
        args.adopt_train.as_deref(),
    )?;
    let train = resolve_init_train(&rt.git, args, worktrees_dir)?;

    let all_claims = list_all_claims(&rt.git, args.remote.as_deref())?;
    let other_merged = list_other_concerts_merged(&rt.git, &args.concert_id)?;
    let now = rt.clock.now_iso();

    let transition = init_concert(
        InitInput {
            concert_id: args.concert_id.clone(),
            roadmap: args.roadmap.clone(),
            explicit_repo: args.explicit_repo.clone(),
            sem_capacities: args.sem_capacities.clone(),
            worktrees_dir: worktrees_dir.to_owned(),
            remote: args.remote.clone(),
            base_branch: base_branch.to_owned(),
            verify_cmd: args.verify_cmd.clone(),
            train_slug: train.slug.clone(),
            train_branch: train.branch.clone(),
            train_worktree: train.worktree.clone(),
            adopted_train: train.adopted,
            boarded,
            dag_source_kind: loaded.source_kind,
            receipt: loaded.receipt,
            dag: loaded.dag,
            admission: loaded.admission,
            train_limits: args.train_limits,
            review_policy: args.review_policy.clone(),
            now,
        },
        &all_claims,
        &other_merged,
    )?;

    let (dag_oid, disc_oid, state_oid) = commit_init_transaction(
        &rt.git,
        &args.concert_id,
        &transition,
        &train,
        worktrees_dir,
        base_branch,
    )?;

    write_init_output(
        stdout,
        args,
        &transition,
        &train,
        (&dag_oid, &disc_oid, &state_oid),
    )
}

fn commit_init_transaction(
    git: &GitAdapter,
    concert_id: &ConcertId,
    transition: &InitTransition,
    train: &TrainSetup,
    worktrees_dir: &str,
    base_branch: &str,
) -> Result<(String, String, String), CmdError> {
    let dag_ref = concert_id.dag_ref();
    let disc_ref = concert_id.discoveries_ref();
    let state_ref = concert_id.state_ref();
    let mut guard = InitRollbackGuard::new(git);

    let dag_oid = git.ref_try_create_json_cas(
        &dag_ref,
        &transition.dag_container.to_json().to_pretty_string(),
        &format!("symphony({concert_id}): init dag"),
    )?;
    guard.dag_ref = Some((dag_ref, dag_oid.clone()));

    let disc_oid = git.ref_try_create_json_cas(
        &disc_ref,
        &transition.discoveries.to_json().to_pretty_string(),
        &format!("symphony({concert_id}): init discoveries"),
    )?;
    guard.disc_ref = Some((disc_ref, disc_oid.clone()));

    let state_oid = git.ref_try_create_json_cas(
        &state_ref,
        &transition.state.to_json_pretty(),
        &format!("symphony({concert_id}): init state epoch=1"),
    )?;
    guard.state_ref = Some((state_ref, state_oid.clone()));

    if train.need_wt_create {
        let concert_wt_dir = PathBuf::from(worktrees_dir).join(concert_id.as_str());
        if !concert_wt_dir.is_dir() {
            fs::create_dir_all(&concert_wt_dir).map_err(|err| {
                CmdError::domain(format!(
                    "init: failed to create worktrees directory {}: {err}",
                    concert_wt_dir.display()
                ))
            })?;
            guard.concert_dir = Some(concert_wt_dir);
        }
        let wt_path = PathBuf::from(&train.worktree);
        let wt_path_existed = wt_path.exists();
        if !wt_path_existed {
            guard.worktree = Some(wt_path.clone());
        }
        if train.adopted {
            git.worktree_add(
                &wt_path,
                &WorktreeAddSpec::ExistingBranch {
                    branch: train.branch.clone(),
                },
            )?;
        } else {
            guard.branch = Some(train.branch.clone());
            git.worktree_add(
                &wt_path,
                &WorktreeAddSpec::NewBranch {
                    branch: train.branch.clone(),
                    start_point: base_branch.to_owned(),
                },
            )?;
        }
    }

    guard.commit();
    Ok((dag_oid, disc_oid, state_oid))
}

fn write_init_output<Out: Write>(
    stdout: &mut Out,
    args: &InitArgs,
    transition: &InitTransition,
    train: &TrainSetup,
    oids: (&str, &str, &str),
) -> Result<(), CmdError> {
    let (dag_oid, disc_oid, state_oid) = oids;
    if args.json_out {
        let mut refs = JsonObject::new();
        refs.insert(String::from("dag"), JsonValue::from(dag_oid));
        refs.insert(String::from("discoveries"), JsonValue::from(disc_oid));
        refs.insert(String::from("state"), JsonValue::from(state_oid));

        let mut out = JsonObject::new();
        out.insert(String::from("event"), JsonValue::from("init"));
        out.insert(
            String::from("concert_id"),
            JsonValue::from(transition.state.concert_id.as_str()),
        );
        out.insert(
            String::from("execution_repo"),
            JsonValue::from(
                transition
                    .state
                    .execution_repo
                    .as_ref()
                    .map(RepoSlug::as_str),
            ),
        );
        out.insert(
            String::from("admission_complete"),
            JsonValue::from(transition.dag_container.is_admission_complete()),
        );
        out.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        out.insert(
            String::from("active_train"),
            transition.state.active_train.to_json(),
        );
        out.insert(
            String::from("train_limits"),
            transition.state.effective_train_limits().to_json(),
        );
        out.insert(
            String::from("review_policy"),
            transition.state.effective_review_policy().to_json(),
        );
        out.insert(
            String::from("merged_tasks"),
            str_vec_json(&transition.state.merged_tasks),
        );
        out.insert(
            String::from("frontier_count"),
            JsonValue::from(u64::try_from(transition.frontier.eligible.len()).unwrap_or(u64::MAX)),
        );
        out.insert(
            String::from("frontier"),
            frontier_entries_to_json(&transition.frontier.eligible),
        );
        out.insert(
            String::from("withheld"),
            withheld_entries_to_json(&transition.frontier.withheld),
        );
        out.insert(String::from("refs"), JsonValue::Object(refs));
        write_json_out(stdout, &JsonValue::Object(out))
    } else {
        let repo_label = transition
            .state
            .execution_repo
            .as_ref()
            .map_or("unscoped", RepoSlug::as_str);
        let text = format!(
            "Initialized concert {} (epoch 1, repo {repo_label})\n  active_train: {} ({})\n  boarded:      {}\n  frontier:     {} ready task(s)\n",
            args.concert_id,
            train.branch,
            train.worktree,
            transition.state.merged_tasks.len(),
            transition.frontier.eligible.len(),
        );
        write_text(stdout, &text)
    }
}

// ---------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------

struct SimpleConcertArgs {
    concert_id: ConcertId,
    json_out: bool,
}

fn parse_simple_concert_args(
    cmd_name: &str,
    usage: &'static str,
    args: &[String],
) -> Result<ParseOutcome<SimpleConcertArgs>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut json_out = false;
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(ParseOutcome::Help(usage)),
            other => {
                return Err(CmdError::usage(format!(
                    "{cmd_name}: unknown option: {other}"
                )));
            }
        }
    }
    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage(format!(
            "{cmd_name}: --concert is required"
        )));
    };
    Ok(ParseOutcome::Args(SimpleConcertArgs {
        concert_id: ConcertId::parse(&cid_str)?,
        json_out,
    }))
}

fn cmd_status<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_simple_concert_args("status", STATUS_USAGE, raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let rt = Runtime::open()?;
    let state = read_state_required(&rt.git, &args.concert_id)?;
    let dag_container = read_dag_required(&rt.git, &args.concert_id)?;
    let disc = read_discoveries_required(&rt.git, &args.concert_id)?;

    let all_claims = list_all_claims(&rt.git, state.remote.as_deref())?;
    let other_merged = list_other_concerts_merged(&rt.git, &args.concert_id)?;
    let details = compute_frontier_details(
        &dag_container,
        &FrontierContext::from_state(&state),
        &all_claims,
        &other_merged,
    );

    let self_claims: Vec<&ClaimPayload> = all_claims
        .iter()
        .filter(|c| c.concert_id == state.concert_id.as_str())
        .collect();
    let open_discoveries: Vec<&DiscoveryTicket> = disc
        .tickets
        .iter()
        .filter(|t| t.status == DiscoveryStatus::Open)
        .collect();

    let effective_repo = state
        .execution_repo
        .as_ref()
        .map(RepoSlug::as_str)
        .or(dag_container.execution_repo.as_deref())
        .or(dag_container.dag.source.repository.as_deref());

    let mut merged_caps = dag_container
        .admission
        .as_ref()
        .map_or_default(|a| a.sem_capacities.clone());
    for (k, &v) in &state.sem_capacities {
        merged_caps.insert(k.clone(), v);
    }

    let active_review = resolve_train_status_view(&rt.git, &state, &state.active_train)?;
    let mut in_flight_views = Vec::with_capacity(state.in_flight_trains.len());
    for train in &state.in_flight_trains {
        in_flight_views.push(resolve_train_status_view(&rt.git, &state, train)?);
    }

    if args.json_out {
        let out = build_status_json(
            &state,
            &dag_container,
            effective_repo,
            &merged_caps,
            &self_claims,
            all_claims.len(),
            &open_discoveries,
            &details,
            &active_review,
            &in_flight_views,
        );
        write_json_out(stdout, &out)
    } else {
        let repo_label = effective_repo.unwrap_or("unscoped");
        let active_review_label = format_train_review_summary(&active_review.review);
        let text = format!(
            concat!(
                "Concert: {} (epoch {}, repo {})\n",
                "  active_train:     {} ({})\n",
                "  active_review:    {}\n",
                "  in_flight_trains: {}\n",
                "  landed_trains:    {}\n",
                "  merged_tasks:     {}\n",
                "  claimed (self):   {} (repo-wide: {})\n",
                "  parked_tasks:     {}\n",
                "  ejection_holds:   {}\n",
                "  open_discoveries: {}\n",
                "  frontier_ready:   {} (withheld: {})\n",
            ),
            state.concert_id,
            state.epoch,
            repo_label,
            state.active_train.branch,
            state.active_train.worktree,
            active_review_label,
            state.in_flight_trains.len(),
            state.landed_trains.len(),
            state.merged_tasks.len(),
            self_claims.len(),
            all_claims.len(),
            state.parked_tasks.len(),
            state.ejection_holds.len(),
            open_discoveries.len(),
            details.eligible.len(),
            details.withheld.len(),
        );
        write_text(stdout, &text)
    }
}

struct TrainStatusView {
    head_sha: Option<Oid>,
    review: TrainReviewStatus,
}

fn resolve_train_status_view(
    git: &GitAdapter,
    state: &ConcertState,
    train: &TrainInfo,
) -> Result<TrainStatusView, CmdError> {
    let branch_spec = format!("refs/heads/{}^{{commit}}", train.branch);
    let head_sha = git
        .ref_oid(&branch_spec)?
        .map(|raw| Oid::parse(&raw))
        .transpose()?;
    let review = compute_train_review_status(state, &train.slug, head_sha.as_ref());
    Ok(TrainStatusView { head_sha, review })
}

fn train_info_with_review_json(train: &TrainInfo, view: &TrainStatusView) -> JsonValue {
    let mut obj = match train.to_json() {
        JsonValue::Object(map) => map,
        _ => JsonObject::new(),
    };
    obj.insert(
        String::from("head_sha"),
        JsonValue::from(view.head_sha.as_ref().map(Oid::as_str)),
    );
    obj.insert(
        String::from("latest_review"),
        view.review
            .latest_review
            .as_ref()
            .map_or(JsonValue::Null, TrainReviewRecord::to_json),
    );
    obj.insert(
        String::from("review_current"),
        JsonValue::from(view.review.review_current),
    );
    JsonValue::Object(obj)
}

fn format_train_review_summary(review: &TrainReviewStatus) -> String {
    match &review.latest_review {
        None => String::from("none"),
        Some(rec) => {
            let freshness = if review.review_current {
                "current"
            } else {
                "stale"
            };
            format!(
                "{} ({freshness}, {} @ {})",
                rec.verdict,
                rec.reviewer,
                rec.sha.short()
            )
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "assembles the exact wire JSON status projection from pre-computed components"
)]
fn build_status_json(
    state: &ConcertState,
    dag_container: &DagContainer,
    effective_repo: Option<&str>,
    merged_caps: &BTreeMap<String, u64>,
    self_claims: &[&ClaimPayload],
    all_claims_count: usize,
    open_discoveries: &[&DiscoveryTicket],
    details: &FrontierDetails,
    active_review: &TrainStatusView,
    in_flight_views: &[TrainStatusView],
) -> JsonValue {
    let mut out = build_status_state_fields(state, active_review, in_flight_views);
    out.insert(
        String::from("execution_repo"),
        JsonValue::from(effective_repo),
    );
    out.insert(
        String::from("admission_complete"),
        JsonValue::from(dag_container.is_admission_complete()),
    );
    out.insert(
        String::from("sem_capacities"),
        JsonValue::Object(
            merged_caps
                .iter()
                .map(|(k, v)| (k.clone(), JsonValue::from(*v)))
                .collect(),
        ),
    );
    out.insert(
        String::from("dag_sha256"),
        JsonValue::from(dag_container.dag_sha256.as_str()),
    );
    out.insert(
        String::from("claims"),
        JsonValue::Array(self_claims.iter().map(|c| c.to_json()).collect()),
    );
    out.insert(
        String::from("all_claims_count"),
        JsonValue::from(u64::try_from(all_claims_count).unwrap_or(u64::MAX)),
    );
    out.insert(
        String::from("open_discoveries"),
        JsonValue::Array(open_discoveries.iter().map(|t| t.to_json()).collect()),
    );
    out.insert(
        String::from("frontier"),
        frontier_entries_to_json(&details.eligible),
    );
    out.insert(
        String::from("withheld"),
        withheld_entries_to_json(&details.withheld),
    );
    JsonValue::Object(out)
}

fn build_status_state_fields(
    state: &ConcertState,
    active_review: &TrainStatusView,
    in_flight_views: &[TrainStatusView],
) -> JsonObject {
    let mut out = JsonObject::new();
    out.insert(
        String::from("concert_id"),
        JsonValue::from(state.concert_id.as_str()),
    );
    out.insert(String::from("epoch"), JsonValue::from(state.epoch));
    out.insert(
        String::from("roadmap"),
        JsonValue::from(state.roadmap.as_deref()),
    );
    out.insert(
        String::from("worktrees_dir"),
        JsonValue::from(state.worktrees_dir.as_str()),
    );
    out.insert(
        String::from("remote"),
        JsonValue::from(state.remote.as_deref()),
    );
    out.insert(
        String::from("verify_cmd"),
        JsonValue::from(state.verify_cmd.as_deref()),
    );
    out.insert(
        String::from("active_train"),
        train_info_with_review_json(&state.active_train, active_review),
    );
    out.insert(
        String::from("train_limits"),
        state.effective_train_limits().to_json(),
    );
    out.insert(
        String::from("review_policy"),
        state.effective_review_policy().to_json(),
    );
    out.insert(
        String::from("in_flight_trains"),
        JsonValue::Array(
            state
                .in_flight_trains
                .iter()
                .zip(in_flight_views.iter())
                .map(|(train, view)| train_info_with_review_json(train, view))
                .collect(),
        ),
    );
    out.insert(
        String::from("landed_trains"),
        JsonValue::Array(state.landed_trains.iter().map(TrainInfo::to_json).collect()),
    );
    out.insert(
        String::from("merged_tasks"),
        str_vec_json(&state.merged_tasks),
    );
    out.insert(
        String::from("parked_tasks"),
        JsonValue::Object(
            state
                .parked_tasks
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
        ),
    );
    out.insert(
        String::from("ejection_holds"),
        JsonValue::Object(
            state
                .ejection_holds
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
        ),
    );
    out.insert(
        String::from("train_issues"),
        train_issues_status_json(&state.train_issues),
    );
    out.insert(
        String::from("train_reviews"),
        train_reviews_status_json(&state.train_reviews),
    );
    out.insert(
        String::from("ejected_tasks"),
        JsonValue::Array(
            state
                .ejected_tasks
                .iter()
                .map(EjectedTaskRecord::to_json)
                .collect(),
        ),
    );
    out
}

fn train_issues_status_json(train_issues: &BTreeMap<String, Vec<TrainIssueRecord>>) -> JsonValue {
    JsonValue::Object(
        train_issues
            .iter()
            .map(|(slug, recs)| {
                (
                    slug.clone(),
                    JsonValue::Array(recs.iter().map(TrainIssueRecord::to_json).collect()),
                )
            })
            .collect(),
    )
}

fn train_reviews_status_json(
    train_reviews: &BTreeMap<String, Vec<TrainReviewRecord>>,
) -> JsonValue {
    JsonValue::Object(
        train_reviews
            .iter()
            .map(|(slug, recs)| {
                (
                    slug.clone(),
                    JsonValue::Array(recs.iter().map(TrainReviewRecord::to_json).collect()),
                )
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// frontier
// ---------------------------------------------------------------------------

fn cmd_frontier<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_simple_concert_args("frontier", FRONTIER_USAGE, raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let rt = Runtime::open()?;
    let state = read_state_required(&rt.git, &args.concert_id)?;
    let dag_container = read_dag_required(&rt.git, &args.concert_id)?;

    let all_claims = list_all_claims(&rt.git, state.remote.as_deref())?;
    let other_merged = list_other_concerts_merged(&rt.git, &args.concert_id)?;
    let details = compute_frontier_details(
        &dag_container,
        &FrontierContext::from_state(&state),
        &all_claims,
        &other_merged,
    );

    if args.json_out {
        write_json_out(stdout, &frontier_entries_to_json(&details.eligible))
    } else if details.eligible.is_empty() {
        write_text(
            stdout,
            &format!(
                "No ready tasks on frontier for concert {}\n",
                args.concert_id
            ),
        )
    } else {
        let mut out = String::new();
        for (idx, entry) in details.eligible.iter().enumerate() {
            let rank = idx.saturating_add(1);
            let _ = writeln!(
                out,
                "{rank}. {} [wave={} unlocks={}] {}",
                entry.id, entry.wave, entry.unlocks_count, entry.title
            );
        }
        write_text(stdout, &out)
    }
}

// ---------------------------------------------------------------------------
// refresh-dag
// ---------------------------------------------------------------------------

struct RefreshDagArgs {
    concert_id: ConcertId,
    roadmap: Option<String>,
    dag_file: Option<String>,
    plan_file: Option<String>,
    explicit_repo: Option<RepoSlug>,
    sem_capacities_override: BTreeMap<String, u64>,
    allow_unadmitted: bool,
    json_out: bool,
}

fn parse_refresh_dag_args(args: &[String]) -> Result<ParseOutcome<RefreshDagArgs>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut roadmap: Option<String> = None;
    let mut dag_file: Option<String> = None;
    let mut plan_file: Option<String> = None;
    let mut explicit_repo_raw: Option<String> = None;
    let mut sem_capacities_override = BTreeMap::new();
    let mut allow_unadmitted = false;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--roadmap" => roadmap = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--dag-file" => dag_file = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--plan-file" => plan_file = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--repo" => explicit_repo_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--sem-capacity" => {
                let raw = next_opt_value(arg, args, &mut idx)?;
                let (name, cap) = parse_semaphore_capacity(raw)?;
                sem_capacities_override.insert(name, cap);
            }
            "--allow-unadmitted-dag" => {
                allow_unadmitted = true;
                idx = idx.saturating_add(1);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(ParseOutcome::Help(REFRESH_DAG_USAGE)),
            other => {
                return Err(CmdError::usage(format!(
                    "refresh-dag: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("refresh-dag: --concert is required"));
    };
    let concert_id = ConcertId::parse(&cid_str)?;
    let explicit_repo = explicit_repo_raw
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(RepoSlug::parse)
        .transpose()?;
    validate_dag_plan_file_args("refresh-dag", dag_file.as_deref(), plan_file.as_deref())?;

    Ok(ParseOutcome::Args(RefreshDagArgs {
        concert_id,
        roadmap,
        dag_file,
        plan_file,
        explicit_repo,
        sem_capacities_override,
        allow_unadmitted,
        json_out,
    }))
}

fn cmd_refresh_dag<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_refresh_dag_args(raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let rt = Runtime::open()?;
    let lock_req = LockRequest {
        note: format!("refresh-dag concert {}", args.concert_id),
        keys: vec![
            format!("symphony/concerts/{}/dag", args.concert_id),
            format!("symphony/concerts/{}/state", args.concert_id),
        ],
    };

    rt.locks.with_lock(&lock_req, |_guard| {
        execute_locked_refresh_dag(&rt, &args, stdout)
    })??;
    Ok(())
}

fn execute_locked_refresh_dag<Out: Write>(
    rt: &Runtime,
    args: &RefreshDagArgs,
    stdout: &mut Out,
) -> Result<(), CmdError> {
    let state_ref = args.concert_id.state_ref();
    let dag_ref = args.concert_id.dag_ref();
    let state_oid = rt.git.ref_oid(&state_ref)?;
    let dag_oid = rt.git.ref_oid(&dag_ref)?;
    let state = read_state_required(&rt.git, &args.concert_id)?;

    let effective_roadmap = args
        .roadmap
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(state.roadmap.as_deref());

    let mut merged_caps = state.sem_capacities.clone();
    for (k, &v) in &args.sem_capacities_override {
        merged_caps.insert(k.clone(), v);
    }

    let loaded = load_dag_and_admission(
        &rt.git,
        &DagLoadArgs {
            cmd_name: "refresh-dag",
            roadmap: effective_roadmap,
            dag_file: args.dag_file.as_deref(),
            plan_file: args.plan_file.as_deref(),
            explicit_repo: args.explicit_repo.as_ref(),
            existing_repo: state.execution_repo.as_ref(),
            sem_capacities: &merged_caps,
            allow_unadmitted: args.allow_unadmitted,
        },
    )?;

    let all_claims = list_all_claims(&rt.git, state.remote.as_deref())?;
    let other_merged = list_other_concerts_merged(&rt.git, &args.concert_id)?;
    let now = rt.clock.now_iso();

    let transition = apply_refresh_dag(
        &state,
        RefreshDagInput {
            roadmap: effective_roadmap.map(str::to_owned),
            explicit_repo: args.explicit_repo.clone(),
            sem_capacities_override: args.sem_capacities_override.clone(),
            dag_source_kind: loaded.source_kind,
            receipt: loaded.receipt,
            dag: loaded.dag,
            admission: loaded.admission,
            now,
        },
        &all_claims,
        &other_merged,
    )?;

    rt.git.ref_write_json_cas(
        &dag_ref,
        &transition.dag_container.to_json().to_pretty_string(),
        dag_oid.as_deref(),
        &format!(
            "symphony({}): refresh dag epoch={}",
            args.concert_id, transition.state.epoch
        ),
    )?;
    rt.git.ref_write_json_cas(
        &state_ref,
        &transition.state.to_json_pretty(),
        state_oid.as_deref(),
        &format!(
            "symphony({}): bump epoch={} after refresh-dag",
            args.concert_id, transition.state.epoch
        ),
    )?;

    write_refresh_dag_output(stdout, args, &transition)
}

fn write_refresh_dag_output<Out: Write>(
    stdout: &mut Out,
    args: &RefreshDagArgs,
    transition: &RefreshDagTransition,
) -> Result<(), CmdError> {
    if args.json_out {
        let mut out = JsonObject::new();
        out.insert(String::from("event"), JsonValue::from("refresh-dag"));
        out.insert(
            String::from("concert_id"),
            JsonValue::from(args.concert_id.as_str()),
        );
        out.insert(
            String::from("execution_repo"),
            JsonValue::from(
                transition
                    .state
                    .execution_repo
                    .as_ref()
                    .map(RepoSlug::as_str),
            ),
        );
        out.insert(
            String::from("admission_complete"),
            JsonValue::from(transition.dag_container.is_admission_complete()),
        );
        out.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        out.insert(
            String::from("dag_sha256"),
            JsonValue::from(transition.dag_container.dag_sha256.as_str()),
        );
        out.insert(
            String::from("frontier_count"),
            JsonValue::from(u64::try_from(transition.frontier.eligible.len()).unwrap_or(u64::MAX)),
        );
        out.insert(
            String::from("frontier"),
            frontier_entries_to_json(&transition.frontier.eligible),
        );
        out.insert(
            String::from("withheld"),
            withheld_entries_to_json(&transition.frontier.withheld),
        );
        write_json_out(stdout, &JsonValue::Object(out))
    } else {
        write_text(
            stdout,
            &format!(
                "Refreshed DAG for concert {} (epoch {}, sha256 {}, frontier {})\n",
                args.concert_id,
                transition.state.epoch,
                transition.dag_container.dag_sha256,
                transition.frontier.eligible.len()
            ),
        )
    }
}

// ---------------------------------------------------------------------------
// resume
// ---------------------------------------------------------------------------

struct ResumeArgs {
    concert_id: ConcertId,
    worktrees_override: Option<String>,
    json_out: bool,
}

fn parse_resume_args(args: &[String]) -> Result<ParseOutcome<ResumeArgs>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut worktrees_override: Option<String> = None;
    let mut json_out = false;
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--worktrees" => {
                worktrees_override = Some(next_opt_value(arg, args, &mut idx)?.to_owned());
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(ParseOutcome::Help(RESUME_USAGE)),
            other => return Err(CmdError::usage(format!("resume: unknown option: {other}"))),
        }
    }
    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("resume: --concert is required"));
    };
    Ok(ParseOutcome::Args(ResumeArgs {
        concert_id: ConcertId::parse(&cid_str)?,
        worktrees_override,
        json_out,
    }))
}

struct ReconciledTrain {
    role: &'static str,
    slug: String,
    branch: String,
    worktree: String,
    status: &'static str,
}

impl ReconciledTrain {
    fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert(String::from("role"), JsonValue::from(self.role));
        map.insert(String::from("slug"), JsonValue::from(self.slug.as_str()));
        map.insert(
            String::from("branch"),
            JsonValue::from(self.branch.as_str()),
        );
        map.insert(
            String::from("worktree"),
            JsonValue::from(self.worktree.as_str()),
        );
        map.insert(String::from("status"), JsonValue::from(self.status));
        JsonValue::Object(map)
    }
}

fn reconcile_one_train(
    git: &GitAdapter,
    role: &'static str,
    train: &TrainInfo,
    target_wt: &str,
) -> Result<ReconciledTrain, CmdError> {
    let recorded_path = Path::new(&train.worktree);
    let (status, resolved_wt) = if !train.worktree.is_empty()
        && recorded_path.is_dir()
        && git.is_worktree_registered(recorded_path)?
    {
        ("existing", train.worktree.clone())
    } else if !git.branch_exists(&train.branch)? {
        ("missing_branch", target_wt.to_owned())
    } else if let Some(elsewhere) = git.find_worktree_for_branch(&train.branch)? {
        ("existing", elsewhere.to_string_lossy().into_owned())
    } else {
        let _ = git.worktree_prune();
        let target_path = Path::new(target_wt);
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                CmdError::domain(format!(
                    "resume: failed to create worktree parent {}: {err}",
                    parent.display()
                ))
            })?;
        }
        git.worktree_add(
            target_path,
            &WorktreeAddSpec::ExistingBranch {
                branch: train.branch.clone(),
            },
        )?;
        ("reattached", target_wt.to_owned())
    };

    Ok(ReconciledTrain {
        role,
        slug: train.slug.as_str().to_owned(),
        branch: train.branch.clone(),
        worktree: resolved_wt,
        status,
    })
}

struct AuditedClaim {
    claim: ClaimPayload,
    branch_exists: bool,
    worktree_exists: bool,
    orphaned: bool,
    ejection_hold: Option<EjectionHold>,
}

impl AuditedClaim {
    fn to_json(&self) -> JsonValue {
        let mut obj = match self.claim.to_json() {
            JsonValue::Object(map) => map,
            _ => JsonObject::new(),
        };
        obj.insert(
            String::from("branch_exists"),
            JsonValue::from(self.branch_exists),
        );
        obj.insert(
            String::from("worktree_exists"),
            JsonValue::from(self.worktree_exists),
        );
        obj.insert(String::from("orphaned"), JsonValue::from(self.orphaned));
        obj.insert(
            String::from("ejection_hold"),
            self.ejection_hold
                .as_ref()
                .map_or(JsonValue::Null, EjectionHold::to_json),
        );
        JsonValue::Object(obj)
    }
}

fn audit_claims(
    git: &GitAdapter,
    state: &ConcertState,
    all_claims: &[ClaimPayload],
) -> Result<Vec<AuditedClaim>, CmdError> {
    let normalized_holds: BTreeMap<String, &EjectionHold> = state
        .ejection_holds
        .iter()
        .map(|(k, v)| (normalize_issue_key(k), v))
        .collect();

    let mut audited = Vec::new();
    for claim in all_claims {
        if claim.concert_id != state.concert_id.as_str() {
            continue;
        }
        let branch_exists = !claim.branch.is_empty() && git.branch_exists(&claim.branch)?;
        let wt_path = Path::new(&claim.worktree);
        let worktree_exists = !claim.worktree.is_empty()
            && wt_path.is_dir()
            && git.is_worktree_registered(wt_path)?;
        let orphaned = !worktree_exists || !branch_exists;
        let ejection_hold = normalized_holds
            .get(&normalize_issue_key(&claim.issue))
            .map(|h| (*h).clone());
        audited.push(AuditedClaim {
            claim: claim.clone(),
            branch_exists,
            worktree_exists,
            orphaned,
            ejection_hold,
        });
    }
    Ok(audited)
}

fn cmd_resume<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_resume_args(raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let worktrees_override = args
        .worktrees_override
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(resolve_abs_dir)
        .transpose()?;

    let rt = Runtime::open()?;
    let lock_req = LockRequest {
        note: format!("resume concert {}", args.concert_id),
        keys: vec![
            String::from(".git/"),
            format!("symphony/concerts/{}/state", args.concert_id),
        ],
    };

    rt.locks.with_lock(&lock_req, |_guard| {
        execute_locked_resume(
            &rt,
            &args.concert_id,
            worktrees_override.as_deref(),
            args.json_out,
            stdout,
        )
    })??;
    Ok(())
}

fn execute_locked_resume<Out: Write>(
    rt: &Runtime,
    concert_id: &ConcertId,
    worktrees_override: Option<&str>,
    json_out: bool,
    stdout: &mut Out,
) -> Result<(), CmdError> {
    let state_ref = concert_id.state_ref();
    let state_oid = rt.git.ref_oid(&state_ref)?;
    let mut state = read_state_required(&rt.git, concert_id)?;
    let dag_container = read_dag_required(&rt.git, concert_id)?;
    let disc = read_discoveries_required(&rt.git, concert_id)?;

    let mut state_changed = false;
    if let Some(dir) = worktrees_override
        && dir != state.worktrees_dir
    {
        dir.clone_into(&mut state.worktrees_dir);
        state_changed = true;
    }

    let wt_dir = state.worktrees_dir.clone();
    let mut reconciled_trains = Vec::new();

    let active_target = state.active_train.slug.worktree_path(&wt_dir, concert_id);
    let active_rec = reconcile_one_train(&rt.git, "active", &state.active_train, &active_target)?;
    if active_rec.worktree != state.active_train.worktree {
        state.active_train.worktree.clone_from(&active_rec.worktree);
        state_changed = true;
    }
    reconciled_trains.push(active_rec);

    for train in &mut state.in_flight_trains {
        let target = train.slug.worktree_path(&wt_dir, concert_id);
        let rec = reconcile_one_train(&rt.git, "in_flight", train, &target)?;
        if rec.worktree != train.worktree {
            train.worktree.clone_from(&rec.worktree);
            state_changed = true;
        }
        reconciled_trains.push(rec);
    }

    if state_changed {
        state.epoch = state.epoch.saturating_add(1);
        state.updated_at = rt.clock.now_iso();
        rt.git.ref_write_json_cas(
            &state_ref,
            &state.to_json_pretty(),
            state_oid.as_deref(),
            &format!(
                "symphony({concert_id}): resume reconcile epoch={}",
                state.epoch
            ),
        )?;
    }

    let all_claims = list_all_claims(&rt.git, state.remote.as_deref())?;
    let other_merged = list_other_concerts_merged(&rt.git, concert_id)?;
    let details = compute_frontier_details(
        &dag_container,
        &FrontierContext::from_state(&state),
        &all_claims,
        &other_merged,
    );
    let audited_claims = audit_claims(&rt.git, &state, &all_claims)?;
    let open_discoveries: Vec<&DiscoveryTicket> = disc
        .tickets
        .iter()
        .filter(|t| t.status == DiscoveryStatus::Open)
        .collect();

    if json_out {
        let out = build_resume_json(
            &state,
            &reconciled_trains,
            &audited_claims,
            &open_discoveries,
            &details,
        );
        write_json_out(stdout, &out)
    } else {
        let text = format_resume_human(
            &state,
            &reconciled_trains,
            &audited_claims,
            &open_discoveries,
            &details,
        );
        write_text(stdout, &text)
    }
}

fn build_resume_json(
    state: &ConcertState,
    reconciled_trains: &[ReconciledTrain],
    audited_claims: &[AuditedClaim],
    open_discoveries: &[&DiscoveryTicket],
    details: &FrontierDetails,
) -> JsonValue {
    let mut out = JsonObject::new();
    out.insert(String::from("event"), JsonValue::from("resume"));
    out.insert(
        String::from("concert_id"),
        JsonValue::from(state.concert_id.as_str()),
    );
    out.insert(
        String::from("execution_repo"),
        JsonValue::from(state.execution_repo.as_ref().map(RepoSlug::as_str)),
    );
    out.insert(String::from("epoch"), JsonValue::from(state.epoch));
    out.insert(
        String::from("worktrees_dir"),
        JsonValue::from(state.worktrees_dir.as_str()),
    );
    out.insert(
        String::from("reconciled_trains"),
        JsonValue::Array(
            reconciled_trains
                .iter()
                .map(ReconciledTrain::to_json)
                .collect(),
        ),
    );
    out.insert(
        String::from("active_claims"),
        JsonValue::Array(audited_claims.iter().map(AuditedClaim::to_json).collect()),
    );
    out.insert(
        String::from("orphaned_claims"),
        JsonValue::Array(
            audited_claims
                .iter()
                .filter(|c| c.orphaned)
                .map(AuditedClaim::to_json)
                .collect(),
        ),
    );
    out.insert(
        String::from("ejection_holds"),
        JsonValue::Object(
            state
                .ejection_holds
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
        ),
    );
    out.insert(
        String::from("open_discoveries"),
        JsonValue::Array(open_discoveries.iter().map(|t| t.to_json()).collect()),
    );
    out.insert(
        String::from("parked_tasks"),
        JsonValue::Object(
            state
                .parked_tasks
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
        ),
    );
    out.insert(
        String::from("frontier"),
        frontier_entries_to_json(&details.eligible),
    );
    out.insert(
        String::from("withheld"),
        withheld_entries_to_json(&details.withheld),
    );
    JsonValue::Object(out)
}

fn format_resume_human(
    state: &ConcertState,
    reconciled_trains: &[ReconciledTrain],
    audited_claims: &[AuditedClaim],
    open_discoveries: &[&DiscoveryTicket],
    details: &FrontierDetails,
) -> String {
    let mut out = format!(
        "Resumed concert {} (epoch {})\n",
        state.concert_id, state.epoch
    );
    for t in reconciled_trains {
        let _ = writeln!(
            out,
            "  train [{}] {} -> {} ({})",
            t.role, t.branch, t.worktree, t.status
        );
    }
    let orphaned: Vec<&AuditedClaim> = audited_claims.iter().filter(|c| c.orphaned).collect();
    let _ = writeln!(
        out,
        "  active_claims:    {} (orphaned: {})",
        audited_claims.len(),
        orphaned.len()
    );
    for c in orphaned {
        let _ = writeln!(
            out,
            "    ORPHANED {} branch={} (exists={}) worktree={} -> run: git symphony reclaim --concert {} --issue {}",
            c.claim.issue,
            c.claim.branch,
            c.branch_exists,
            c.claim.worktree,
            c.claim.concert_id,
            c.claim.issue
        );
    }
    let _ = writeln!(out, "  ejection_holds:   {}", state.ejection_holds.len());
    for (key, hold) in &state.ejection_holds {
        let _ = writeln!(
            out,
            "    HELD {key} [{}]: {}",
            hold.status.as_str(),
            hold.reason
        );
    }
    let _ = writeln!(out, "  parked_tasks:     {}", state.parked_tasks.len());
    let _ = writeln!(out, "  open_discoveries: {}", open_discoveries.len());
    let _ = writeln!(
        out,
        "  frontier_ready:   {} (withheld: {})",
        details.eligible.len(),
        details.withheld.len()
    );
    out
}

// ---------------------------------------------------------------------------
// sync
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncDirection {
    Both,
    Push,
    Pull,
}

impl SyncDirection {
    fn parse(raw: &str) -> Result<Self, CmdError> {
        match raw {
            "both" => Ok(Self::Both),
            "push" => Ok(Self::Push),
            "pull" => Ok(Self::Pull),
            other => Err(CmdError::usage(format!(
                "sync: invalid --direction: {other} (expected both|push|pull)"
            ))),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Push => "push",
            Self::Pull => "pull",
        }
    }

    const fn includes_pull(self) -> bool {
        matches!(self, Self::Both | Self::Pull)
    }

    const fn includes_push(self) -> bool {
        matches!(self, Self::Both | Self::Push)
    }
}

struct SyncArgs {
    concert_id: ConcertId,
    remote: Option<String>,
    direction: SyncDirection,
    json_out: bool,
}

fn parse_sync_args(args: &[String]) -> Result<ParseOutcome<SyncArgs>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut remote: Option<String> = None;
    let mut direction = SyncDirection::Both;
    let mut json_out = false;
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--remote" => remote = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--direction" => {
                let raw = next_opt_value(arg, args, &mut idx)?;
                direction = SyncDirection::parse(raw)?;
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(ParseOutcome::Help(SYNC_USAGE)),
            other => return Err(CmdError::usage(format!("sync: unknown option: {other}"))),
        }
    }
    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("sync: --concert is required"));
    };
    Ok(ParseOutcome::Args(SyncArgs {
        concert_id: ConcertId::parse(&cid_str)?,
        remote,
        direction,
        json_out,
    }))
}

fn cmd_sync<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_sync_args(raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let rt = Runtime::open()?;
    let lock_req = LockRequest {
        note: format!("sync concert {}", args.concert_id),
        keys: vec![
            String::from(".git/"),
            String::from("symphony/claims/"),
            format!("symphony/concerts/{}/state", args.concert_id),
            format!("symphony/concerts/{}/dag", args.concert_id),
            format!("symphony/concerts/{}/discoveries", args.concert_id),
        ],
    };

    rt.locks
        .with_lock(&lock_req, |_guard| execute_locked_sync(&rt, &args, stdout))??;
    Ok(())
}

fn execute_locked_sync<Out: Write>(
    rt: &Runtime,
    args: &SyncArgs,
    stdout: &mut Out,
) -> Result<(), CmdError> {
    let state_ref = args.concert_id.state_ref();
    let dag_ref = args.concert_id.dag_ref();
    let disc_ref = args.concert_id.discoveries_ref();

    let remote = match args.remote.as_deref().filter(|s| !s.is_empty()) {
        Some(r) => r.to_owned(),
        None => {
            if rt.git.ref_exists(&state_ref)? {
                let st = read_state_required(&rt.git, &args.concert_id)?;
                st.remote.ok_or_else(|| {
                    CmdError::usage("sync: --remote is required (none configured in concert state)")
                })?
            } else {
                return Err(CmdError::usage(
                    "sync: --remote is required (none configured in concert state)",
                ));
            }
        }
    };

    if !rt.git.remote_exists(&remote)? {
        return Err(CmdError::domain(format!(
            "sync: git remote not found: {remote}"
        )));
    }

    let concert_refs = [dag_ref.as_str(), disc_ref.as_str(), state_ref.as_str()];
    let mut pulled_refs = Vec::new();
    let mut pushed_refs = Vec::new();

    if args.direction.includes_pull() {
        sync_pull_phase(&rt.git, &remote, &concert_refs, &mut pulled_refs)?;
    }

    if args.direction.includes_push() {
        sync_push_phase(
            &rt.git,
            &args.concert_id,
            &remote,
            &concert_refs,
            &mut pushed_refs,
        )?;
    }

    if args.json_out {
        let mut out = JsonObject::new();
        out.insert(String::from("event"), JsonValue::from("sync"));
        out.insert(
            String::from("concert_id"),
            JsonValue::from(args.concert_id.as_str()),
        );
        out.insert(String::from("remote"), JsonValue::from(remote.as_str()));
        out.insert(
            String::from("direction"),
            JsonValue::from(args.direction.as_str()),
        );
        out.insert(
            String::from("pulled"),
            JsonValue::Array(
                pulled_refs
                    .iter()
                    .map(|r| JsonValue::from(r.as_str()))
                    .collect(),
            ),
        );
        out.insert(
            String::from("pushed"),
            JsonValue::Array(
                pushed_refs
                    .iter()
                    .map(|r| JsonValue::from(r.as_str()))
                    .collect(),
            ),
        );
        write_json_out(stdout, &JsonValue::Object(out))
    } else {
        write_text(
            stdout,
            &format!(
                "Synced concert {} with {} (pulled {}, pushed {})\n",
                args.concert_id,
                remote,
                pulled_refs.len(),
                pushed_refs.len()
            ),
        )
    }
}

fn sync_pull_phase(
    git: &GitAdapter,
    remote: &str,
    concert_refs: &[&str],
    pulled_refs: &mut Vec<String>,
) -> Result<(), CmdError> {
    git.remote_fetch_claims(remote)?;
    let remote_prefix = format!("refs/symphony/remote/{remote}/claims/");
    for entry in git.list_refs(&[&remote_prefix])? {
        if let Some(rel) = entry.reference.strip_prefix(&remote_prefix) {
            let local_claim = format!("refs/symphony/claims/{rel}");
            if !git.ref_exists(&local_claim)? {
                git.ref_update_oid_cas(&local_claim, &entry.oid, None)?;
                pulled_refs.push(local_claim);
            }
        }
    }

    for &cref in concert_refs {
        let Some(rem_oid) = git.remote_ref_oid(remote, cref)? else {
            continue;
        };
        let suffix = cref.strip_prefix("refs/symphony/").unwrap_or(cref);
        let tmp_ref = format!("refs/symphony/remote/{remote}/{suffix}");
        let _ = git.remote_fetch_ref(remote, cref, &tmp_ref)?;
        match git.ref_oid(cref)? {
            None => {
                git.ref_update_oid_cas(cref, &rem_oid, None)?;
                pulled_refs.push(cref.to_owned());
            }
            Some(loc_oid) if loc_oid == rem_oid => {}
            Some(loc_oid) if git.is_ancestor(&loc_oid, &rem_oid, None)? => {
                git.ref_update_oid_cas(cref, &rem_oid, Some(&loc_oid))?;
                pulled_refs.push(cref.to_owned());
            }
            Some(loc_oid) if git.is_ancestor(&rem_oid, &loc_oid, None)? => {}
            Some(loc_oid) => {
                return Err(CmdError::domain(format!(
                    "sync: ref {cref} diverged between local ({loc_oid}) and {remote} ({rem_oid})"
                )));
            }
        }
    }
    Ok(())
}

fn sync_push_phase(
    git: &GitAdapter,
    concert_id: &ConcertId,
    remote: &str,
    concert_refs: &[&str],
    pushed_refs: &mut Vec<String>,
) -> Result<(), CmdError> {
    let mut updates = Vec::new();
    for &cref in concert_refs {
        if let Some(loc_oid) = git.ref_oid(cref)? {
            let rem_oid = git.remote_ref_oid(remote, cref)?;
            if rem_oid.as_deref() != Some(loc_oid.as_str()) {
                updates.push(RemoteCasUpdate {
                    source: Some(cref.to_owned()),
                    remote_ref: cref.to_owned(),
                    expected_remote_oid: rem_oid,
                });
                pushed_refs.push(cref.to_owned());
            }
        }
    }

    for entry in git.list_ref_json_entries(&["refs/symphony/claims/"])? {
        let claim_concert = parse_json(&entry.payload_json).ok().and_then(|v| {
            v.get("concert_id")
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
        });
        if claim_concert.as_deref() != Some(concert_id.as_str()) {
            continue;
        }
        let rem_oid = git.remote_ref_oid(remote, &entry.reference)?;
        if rem_oid.as_deref() != Some(entry.oid.as_str()) {
            updates.push(RemoteCasUpdate {
                source: Some(entry.reference.clone()),
                remote_ref: entry.reference.clone(),
                expected_remote_oid: rem_oid,
            });
            pushed_refs.push(entry.reference);
        }
    }

    if !updates.is_empty() {
        git.remote_push_atomic_cas(remote, &updates).map_err(|_| {
            CmdError::domain(format!(
                "sync: atomic CAS push to {remote} failed (remote moved concurrently)"
            ))
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// cleanup
// ---------------------------------------------------------------------------

struct CleanupArgs {
    concert_id: ConcertId,
    force: bool,
    json_out: bool,
}

fn parse_cleanup_args(args: &[String]) -> Result<ParseOutcome<CleanupArgs>, CmdError> {
    let mut concert_raw: Option<String> = None;
    let mut force = false;
    let mut json_out = false;
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(arg, args, &mut idx)?.to_owned()),
            "--force" => {
                force = true;
                idx = idx.saturating_add(1);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(ParseOutcome::Help(CLEANUP_USAGE)),
            other => return Err(CmdError::usage(format!("cleanup: unknown option: {other}"))),
        }
    }
    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("cleanup: --concert is required"));
    };
    Ok(ParseOutcome::Args(CleanupArgs {
        concert_id: ConcertId::parse(&cid_str)?,
        force,
        json_out,
    }))
}

fn cmd_cleanup<Out: Write>(raw_args: &[String], stdout: &mut Out) -> Result<(), CmdError> {
    let args = match parse_cleanup_args(raw_args)? {
        ParseOutcome::Help(text) => return write_text(stdout, text),
        ParseOutcome::Args(a) => a,
    };

    let rt = Runtime::open_stable()?;
    let lock_req = LockRequest {
        note: format!("cleanup concert {}", args.concert_id),
        keys: vec![
            String::from(".git/"),
            String::from("symphony/claims/"),
            format!("symphony/concerts/{}/state", args.concert_id),
            format!("symphony/concerts/{}/dag", args.concert_id),
            format!("symphony/concerts/{}/discoveries", args.concert_id),
        ],
    };

    rt.locks.with_lock(&lock_req, |_guard| {
        execute_locked_cleanup(&rt, &args, stdout)
    })??;
    Ok(())
}

fn execute_locked_cleanup<Out: Write>(
    rt: &Runtime,
    args: &CleanupArgs,
    stdout: &mut Out,
) -> Result<(), CmdError> {
    let state_ref = args.concert_id.state_ref();
    let dag_ref = args.concert_id.dag_ref();
    let disc_ref = args.concert_id.discoveries_ref();
    let state = read_state_required(&rt.git, &args.concert_id)?;

    let local_claims = list_local_claims(&rt.git)?;
    let self_claims: Vec<&ClaimPayload> = local_claims
        .iter()
        .filter(|c| c.concert_id == args.concert_id.as_str())
        .collect();
    if !self_claims.is_empty() && !args.force {
        return Err(CmdError::domain(format!(
            "cleanup: concert '{}' still has {} active claim(s); finish/reclaim them or pass --force",
            args.concert_id,
            self_claims.len()
        )));
    }

    let wt_dir = state.worktrees_dir.trim_end_matches('/');
    let managed_root = format!("{wt_dir}/{}", args.concert_id);
    let managed_prefix = format!("{managed_root}/");
    let main_root = rt.git.repo_main_root()?;

    let mut state_wts = BTreeSet::new();
    if !state.active_train.worktree.is_empty() {
        state_wts.insert(state.active_train.worktree.clone());
    }
    for t in state
        .in_flight_trains
        .iter()
        .chain(state.landed_trains.iter())
    {
        if !t.worktree.is_empty() {
            state_wts.insert(t.worktree.clone());
        }
    }
    for parked in state.parked_tasks.values() {
        if let Some(wt) = parked.worktree.as_deref().filter(|s| !s.is_empty()) {
            state_wts.insert(wt.to_owned());
        }
    }

    let remove_mode = if args.force {
        WorktreeRemoveMode::Force
    } else {
        WorktreeRemoveMode::Safe
    };
    for wt_path in &state_wts {
        if wt_path.starts_with(&managed_prefix) && Path::new(wt_path).is_dir() {
            validate_safe_managed_path(wt_path, &managed_root, &main_root)?;
            rt.git.worktree_remove(Path::new(wt_path), remove_mode)?;
        }
    }
    for claim in &self_claims {
        if claim.worktree.starts_with(&managed_prefix) && Path::new(&claim.worktree).is_dir() {
            validate_safe_managed_path(&claim.worktree, &managed_root, &main_root)?;
            rt.git
                .worktree_remove(Path::new(&claim.worktree), WorktreeRemoveMode::Force)?;
        }
    }
    let _ = rt.git.worktree_prune();

    let train_prefix = format!("refs/heads/train/{}/", args.concert_id);
    let task_prefix = format!("refs/heads/symphony/{}/", args.concert_id);
    for entry in rt.git.list_refs(&[&train_prefix, &task_prefix])? {
        if let Some(short) = entry.reference.strip_prefix("refs/heads/") {
            let _ = rt.git.delete_branch_force(short);
        }
    }

    for claim in &self_claims {
        if let Some(cref) = &claim.claim_ref
            && let Some(oid) = rt.git.ref_oid(cref)?
        {
            rt.git.ref_delete_cas(cref, &oid)?;
        }
    }
    for r in [&state_ref, &dag_ref, &disc_ref] {
        if let Some(oid) = rt.git.ref_oid(r)? {
            rt.git.ref_delete_cas(r, &oid)?;
        }
    }

    let pending_prefix = format!("refs/symphony/concerts/{}/pending-merges/", args.concert_id);
    for entry in rt.git.list_refs(&[&pending_prefix])? {
        rt.git.ref_delete_cas(&entry.reference, &entry.oid)?;
    }

    if Path::new(&managed_root).is_dir() {
        validate_safe_managed_path(&managed_root, wt_dir, &main_root)?;
        let _ = fs::remove_dir(&managed_root);
    }

    if args.json_out {
        let mut out = JsonObject::new();
        out.insert(String::from("event"), JsonValue::from("cleanup"));
        out.insert(
            String::from("concert_id"),
            JsonValue::from(args.concert_id.as_str()),
        );
        out.insert(String::from("cleaned"), JsonValue::from(true));
        write_json_out(stdout, &JsonValue::Object(out))
    } else {
        write_text(stdout, &format!("Cleaned up concert {}\n", args.concert_id))
    }
}

fn str_vec_json(items: &[String]) -> JsonValue {
    JsonValue::Array(items.iter().map(|s| JsonValue::from(s.as_str())).collect())
}

fn frontier_entries_to_json(entries: &[FrontierEntry]) -> JsonValue {
    JsonValue::Array(entries.iter().map(FrontierEntry::to_json).collect())
}

fn withheld_entries_to_json(entries: &[WithheldEntry]) -> JsonValue {
    JsonValue::Array(entries.iter().map(WithheldEntry::to_json).collect())
}
