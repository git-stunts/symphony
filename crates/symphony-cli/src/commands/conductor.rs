//! Conductor and dispatcher CLI subcommands:
//! `flip-train`, `record-review`, `mark-landed`, `eject`, `reconcile`, `discoveries`,
//! `discovery-add`, and `discovery-resolve` (`discovery-ack`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use symphony_core::error::{CoreError, DomainError, UsageError};
use symphony_core::gate::{PrGateSnapshot, TrainGateReport, evaluate_train_gate};
use symphony_core::json::{JsonObject, JsonValue, parse_json};
use symphony_core::metadata::PROGRAM_NAME;
use symphony_core::model::{
    ClaimPayload, ConcertId, ConcertState, DagContainer, DiscoveriesContainer, DiscoveryKind,
    IssueId, IssueSelector, Oid, ReviewVerdict, TrainInfo, TrainSlug, normalize_issue_key,
};
use symphony_core::state::{
    AncestryProbe, DiscoveryAddInput, DiscoveryFilter, DiscoveryResolveInput, EjectInput,
    FlipTrainInput, MarkLandedInput, ReconcileInput, RecordReviewInput, RecordReviewTransition,
    apply_discovery_add, apply_discovery_resolve, apply_eject, apply_flip_train, apply_mark_landed,
    apply_reconcile, apply_record_review, filter_discoveries, find_reviewable_train,
    plan_mark_landed_ancestry, resolve_issue_selector, validate_eject_boarding,
    validate_mark_landed_review_gate, verify_mark_landed_ancestry,
};

use crate::adapters::{
    ClockAdapter, ClockError, EXIT_DOMAIN, EXIT_USAGE_OR_ENV, GitAdapter, GitError, LockAdapter,
    LockConfig, LockError, LockRequest, WorktreeAddSpec, WorktreeRemoveMode,
};

const MAX_EVIDENCE_BYTES: u64 = 16_384;

const USAGE_FLIP_TRAIN: &str = "\
usage: git symphony flip-train --concert <id> [--next <slug>] [--json]

Refuses to depart when the active train has zero boarded issues, carries active
ejection holds on boarded issues, or when in_flight_trains has reached
train_limits.max_in_flight_trains (configured at `init --max-in-flight-trains`, default 1).
";
const USAGE_RECORD_REVIEW: &str = "usage: git symphony record-review --concert <id> --train <slug> --reviewer <name> --verdict <READY|CHANGES_REQUIRED|INVESTIGATION_REQUIRED|BLOCKED> --sha <commit> [--evidence <ref>] [--json]\n";
const USAGE_CHECK_GATE: &str = "usage: git symphony check-gate --concert <id> --train <slug> [--require-reviewer <name>]... [--pr <number> | --pr-gate-json <file>] [--json]\n";
const USAGE_MARK_LANDED: &str = "\
usage: git symphony mark-landed --concert <id> --train <slug> [--base-ref <ref>] [--json]
  Requires base-branch ancestry and a current READY review attestation for every required
  reviewer in review_policy (default: baker-street; opt out only at init via --no-review-gate).
";
const USAGE_EJECT: &str = "usage: git symphony eject --concert <id> --train <slug> --issue <owner/repo#N|N> --merge-sha <sha> --reason <text> [--json]\n";
const USAGE_RECONCILE: &str = "usage: git symphony reconcile --concert <id> --issue <owner/repo#N|N> [--reason <text>] [--json]\n";
const USAGE_DISCOVERIES: &str =
    "usage: git symphony discoveries --concert <id> [--status all|open|resolved] [--json]\n";
const USAGE_DISCOVERY_ADD: &str = "usage: git symphony discovery-add --concert <id> --kind <failed|missing-edge|new-task|blocked> --reason <text> [--issue <owner/repo#N|N>] [--evidence <file>] [--json]\n";
const USAGE_DISCOVERY_RESOLVE: &str = "usage: git symphony discovery-resolve --concert <id> --id <ticket_id> --resolution <text> [--json]\n";

/// Dispatches conductor and dispatcher subcommands, returning `Some(exit_code)` when handled
/// or `None` if `cmd` is not a conductor/dispatcher command.
pub fn dispatch(
    cmd: &str,
    args: &[String],
    cwd: &Path,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Option<u8> {
    if cmd == "check-gate" {
        return Some(match run_check_gate(args, cwd, stdout) {
            Ok(code) => code,
            Err(err) => {
                let _ = writeln!(stderr, "{PROGRAM_NAME}: {}", err.message);
                err.exit_code
            }
        });
    }

    let result = match cmd {
        "flip-train" => run_flip_train(args, cwd, stdout),
        "record-review" => run_record_review(args, cwd, stdout),
        "mark-landed" => run_mark_landed(args, cwd, stdout),
        "eject" => run_eject(args, cwd, stdout),
        "reconcile" => run_reconcile(args, cwd, stdout),
        "discoveries" => run_discoveries(args, cwd, stdout),
        "discovery-add" => run_discovery_add(args, cwd, stdout),
        "discovery-resolve" | "discovery-ack" => run_discovery_resolve(args, cwd, stdout),
        _ => return None,
    };

    match result {
        Ok(()) => Some(0),
        Err(err) => {
            let _ = writeln!(stderr, "{PROGRAM_NAME}: {}", err.message);
            Some(err.exit_code)
        }
    }
}

#[derive(Debug)]
struct CmdError {
    exit_code: u8,
    message: String,
}

impl CmdError {
    fn domain(msg: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_DOMAIN,
            message: msg.into(),
        }
    }

    fn usage(msg: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_USAGE_OR_ENV,
            message: msg.into(),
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

impl From<CoreError> for CmdError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::Domain(d) => Self::from(d),
            CoreError::Usage(u) => Self::from(u),
        }
    }
}

impl From<ClockError> for CmdError {
    fn from(err: ClockError) -> Self {
        Self {
            exit_code: err.exit_code(),
            message: err.to_string(),
        }
    }
}

impl From<GitError> for CmdError {
    fn from(err: GitError) -> Self {
        Self {
            exit_code: err.exit_code(),
            message: err.to_string(),
        }
    }
}

impl From<LockError> for CmdError {
    fn from(err: LockError) -> Self {
        Self {
            exit_code: err.exit_code(),
            message: err.to_string(),
        }
    }
}

struct RuntimeEnv {
    clock: ClockAdapter,
    git: GitAdapter,
    locks: LockAdapter,
}

impl RuntimeEnv {
    fn discover(cwd: &Path) -> Result<Self, CmdError> {
        let clock = ClockAdapter::from_env()?;
        let git = GitAdapter::discover(cwd, clock.clone())?;
        let lock_cfg = LockConfig::from_env()?;
        let locks = LockAdapter::new(git.repo_dir(), lock_cfg);
        Ok(Self { clock, git, locks })
    }
}

fn next_opt_value<'a>(args: &'a [String], idx: &mut usize, opt: &str) -> Result<&'a str, CmdError> {
    let next_idx = idx.saturating_add(1);
    let Some(val) = args.get(next_idx) else {
        return Err(CmdError::usage(format!("option {opt} requires a value")));
    };
    *idx = next_idx.saturating_add(1);
    Ok(val.as_str())
}

fn write_out(stdout: &mut dyn Write, text: &str) -> Result<(), CmdError> {
    stdout
        .write_all(text.as_bytes())
        .map_err(|err| CmdError::domain(format!("failed writing stdout: {err}")))
}

fn write_json_line(stdout: &mut dyn Write, value: &JsonValue) -> Result<(), CmdError> {
    let mut text = value.to_pretty_string();
    text.push('\n');
    write_out(stdout, &text)
}

fn read_required_ref(
    git: &GitAdapter,
    reference: &str,
    not_found_msg: String,
) -> Result<(Option<String>, String), CmdError> {
    let oid = git.ref_oid(reference)?;
    let Some(payload) = git.ref_read_json(reference)? else {
        return Err(CmdError::domain(not_found_msg));
    };
    Ok((oid, payload))
}

fn list_all_claims(
    git: &GitAdapter,
    remote_filter: Option<&str>,
) -> Result<Vec<ClaimPayload>, CmdError> {
    let mut owned_prefixes = vec![String::from("refs/symphony/claims/")];
    if let Some(remote) = remote_filter.filter(|r| !r.is_empty()) {
        owned_prefixes.push(format!("refs/symphony/remote/{remote}/claims/"));
    }
    let prefix_refs: Vec<&str> = owned_prefixes.iter().map(String::as_str).collect();
    let entries = git.list_ref_json_entries(&prefix_refs)?;

    let mut deduped: BTreeMap<String, ClaimPayload> = BTreeMap::new();
    for entry in entries {
        let Ok(mut claim) = ClaimPayload::from_json_str(&entry.payload_json) else {
            continue;
        };
        claim.claim_ref = Some(entry.reference);
        let key = claim.dedup_key();
        deduped.entry(key).or_insert(claim);
    }
    Ok(deduped.into_values().collect())
}

fn list_other_concerts_merged(
    git: &GitAdapter,
    self_concert: &ConcertId,
) -> Result<Vec<String>, CmdError> {
    let self_state_ref = self_concert.state_ref();
    let entries = git.list_ref_json_entries(&["refs/symphony/concerts/"])?;
    let mut merged_set = std::collections::BTreeSet::new();
    for entry in entries {
        if entry.reference == self_state_ref || !entry.reference.ends_with("/state") {
            continue;
        }
        let Ok(val) = parse_json(&entry.payload_json) else {
            continue;
        };
        if let Some(arr) = val.get("merged_tasks").and_then(JsonValue::as_array) {
            for item in arr {
                if let Some(id) = item.as_str() {
                    merged_set.insert(id.to_owned());
                }
            }
        }
    }
    Ok(merged_set.into_iter().collect())
}

fn with_locked<T>(
    locks: &LockAdapter,
    note: String,
    keys: Vec<String>,
    action: impl FnOnce() -> Result<T, CmdError>,
) -> Result<T, CmdError> {
    let req = LockRequest { note, keys };
    locks.with_lock(&req, |_guard| action())?
}

// ---------------------------------------------------------------------------
// flip-train
// ---------------------------------------------------------------------------

struct FlipTrainArgs {
    concert_id: ConcertId,
    next_slug: Option<TrainSlug>,
    json_out: bool,
}

fn parse_flip_train_args(args: &[String]) -> Result<Option<FlipTrainArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut next_raw: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--next" => next_raw = Some(next_opt_value(args, &mut idx, "--next")?),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "flip-train: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("flip-train: --concert is required"));
    };
    let concert_id = ConcertId::parse(cid_str)?;
    let next_slug = match next_raw.filter(|s| !s.is_empty()) {
        Some(raw) => Some(TrainSlug::parse(raw)?),
        None => None,
    };
    Ok(Some(FlipTrainArgs {
        concert_id,
        next_slug,
        json_out,
    }))
}

fn run_flip_train(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_flip_train_args(args)? else {
        return write_out(stdout, USAGE_FLIP_TRAIN);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;

    let transition = with_locked(
        &rt.locks,
        format!("flip-train concert {cid}"),
        vec![
            String::from(".git/"),
            format!("symphony/concerts/{cid}/state"),
        ],
        || execute_flip_train(&rt, &parsed),
    )?;

    if parsed.json_out {
        let mut in_flight = JsonObject::new();
        in_flight.insert(
            String::from("slug"),
            JsonValue::from(transition.previous_train.slug.as_str()),
        );
        in_flight.insert(
            String::from("branch"),
            JsonValue::from(transition.previous_train.branch.as_str()),
        );

        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("flip-train"));
        obj.insert(String::from("concert_id"), JsonValue::from(cid.as_str()));
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        obj.insert(String::from("in_flight"), JsonValue::Object(in_flight));
        obj.insert(
            String::from("active_train"),
            transition.new_active_train.to_json(),
        );
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        let msg = format!(
            "Flipped concert {cid} train: {} -> {} (epoch {})\n  in_flight:    {}\n  active_train: {} ({})\n",
            transition.previous_train.branch,
            transition.new_active_train.branch,
            transition.state.epoch,
            transition.previous_train.branch,
            transition.new_active_train.branch,
            transition.new_active_train.worktree,
        );
        write_out(stdout, &msg)
    }
}

fn execute_flip_train(
    rt: &RuntimeEnv,
    parsed: &FlipTrainArgs,
) -> Result<symphony_core::state::FlipTrainTransition, CmdError> {
    let cid = &parsed.concert_id;
    let state_ref = cid.state_ref();
    let (state_oid, state_json) =
        read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
    let state = ConcertState::from_json_str(&state_json)?;

    let transition = apply_flip_train(
        &state,
        &FlipTrainInput {
            next_slug: parsed.next_slug.clone(),
            now: rt.clock.now_iso(),
        },
    )?;

    let next_branch = &transition.new_active_train.branch;
    if rt.git.branch_exists(next_branch)? {
        return Err(CmdError::domain(format!(
            "flip-train: branch already exists: {next_branch}"
        )));
    }

    let next_wt = Path::new(&transition.new_active_train.worktree);
    if let Some(parent) = next_wt.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            CmdError::domain(format!(
                "flip-train: failed to create worktree directory {}: {err}",
                parent.display()
            ))
        })?;
    }

    rt.git.worktree_add(
        next_wt,
        &WorktreeAddSpec::NewBranch {
            branch: next_branch.clone(),
            start_point: transition.previous_train.branch.clone(),
        },
    )?;

    let commit_msg = format!(
        "symphony({cid}): flip train {} -> {} epoch={}",
        transition.previous_train.slug, transition.new_active_train.slug, transition.state.epoch
    );
    if let Err(err) = rt.git.ref_write_json_cas(
        &state_ref,
        &transition.state.to_json_pretty(),
        state_oid.as_deref(),
        &commit_msg,
    ) {
        let _ = rt.git.worktree_remove(next_wt, WorktreeRemoveMode::Force);
        let _ = rt.git.worktree_prune();
        let _ = rt.git.delete_branch_force(next_branch);
        return Err(err.into());
    }

    Ok(transition)
}

// ---------------------------------------------------------------------------
// record-review
// ---------------------------------------------------------------------------

struct RecordReviewArgs {
    concert_id: ConcertId,
    train_slug: TrainSlug,
    reviewer: String,
    verdict: ReviewVerdict,
    sha_raw: String,
    evidence: Option<String>,
    json_out: bool,
}

fn parse_record_review_args(args: &[String]) -> Result<Option<RecordReviewArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut train_raw: Option<&str> = None;
    let mut reviewer_raw: Option<&str> = None;
    let mut verdict_raw: Option<&str> = None;
    let mut sha_raw: Option<&str> = None;
    let mut evidence_raw: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--train" => train_raw = Some(next_opt_value(args, &mut idx, "--train")?),
            "--reviewer" => reviewer_raw = Some(next_opt_value(args, &mut idx, "--reviewer")?),
            "--verdict" => verdict_raw = Some(next_opt_value(args, &mut idx, "--verdict")?),
            "--sha" => sha_raw = Some(next_opt_value(args, &mut idx, "--sha")?),
            "--evidence" => evidence_raw = Some(next_opt_value(args, &mut idx, "--evidence")?),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "record-review: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("record-review: --concert is required"));
    };
    let Some(train_str) = train_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("record-review: --train is required"));
    };
    let Some(reviewer_str) = reviewer_raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("record-review: --reviewer is required"));
    };
    let Some(verdict_str) = verdict_raw else {
        return Err(CmdError::usage("record-review: --verdict is required"));
    };
    let Some(sha_str) = sha_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("record-review: --sha is required"));
    };

    let concert_id = ConcertId::parse(cid_str)?;
    let train_slug = TrainSlug::normalize(&concert_id, train_str)?;
    let verdict = ReviewVerdict::parse(verdict_str)?;
    let evidence = evidence_raw.filter(|s| !s.is_empty()).map(str::to_owned);

    Ok(Some(RecordReviewArgs {
        concert_id,
        train_slug,
        reviewer: reviewer_str.to_owned(),
        verdict,
        sha_raw: sha_str.to_owned(),
        evidence,
        json_out,
    }))
}

fn run_record_review(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_record_review_args(args)? else {
        return write_out(stdout, USAGE_RECORD_REVIEW);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;

    let transition = with_locked(
        &rt.locks,
        format!("record-review {cid}/{slug}"),
        vec![format!("symphony/concerts/{cid}/state")],
        || execute_record_review(&rt, &parsed),
    )?;

    format_record_review_output(stdout, &parsed, &transition)
}

fn execute_record_review(
    rt: &RuntimeEnv,
    parsed: &RecordReviewArgs,
) -> Result<RecordReviewTransition, CmdError> {
    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;
    let state_ref = cid.state_ref();
    let (state_oid, state_json) =
        read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
    let state = ConcertState::from_json_str(&state_json)?;

    let train = find_reviewable_train(&state, slug).map_err(|err| match err {
        DomainError::TrainAlreadyLanded { concert_id, slug } => CmdError::domain(format!(
            "record-review: train '{slug}' is already landed in concert '{concert_id}'"
        )),
        DomainError::TrainNotFound { concert_id, slug } => CmdError::domain(format!(
            "record-review: train '{slug}' not found in concert '{concert_id}'"
        )),
        other => CmdError::from(other),
    })?;

    let branch_commit_spec = format!("refs/heads/{}^{{commit}}", train.branch);
    let Some(raw_train_head) = rt.git.ref_oid(&branch_commit_spec)? else {
        return Err(CmdError::domain(format!(
            "record-review: train branch '{}' (refs/heads/{}) does not exist",
            train.branch, train.branch
        )));
    };
    let train_head_sha = Oid::parse(&raw_train_head)?;

    let Ok(resolved_sha_str) = rt.git.resolve_commit(&parsed.sha_raw, None) else {
        return Err(CmdError::domain(format!(
            "record-review: --sha '{}' cannot be resolved to a commit",
            parsed.sha_raw
        )));
    };
    let resolved_sha = Oid::parse(&resolved_sha_str)?;

    let transition = apply_record_review(
        &state,
        &RecordReviewInput {
            train_slug: slug.clone(),
            reviewer: parsed.reviewer.clone(),
            verdict: parsed.verdict,
            sha: resolved_sha,
            train_head_sha,
            evidence: parsed.evidence.clone(),
            now: rt.clock.now_iso(),
        },
    )?;

    let commit_msg = format!(
        "symphony({cid}): record-review {} {} {} epoch={}",
        slug, transition.review.reviewer, transition.review.verdict, transition.state.epoch
    );
    rt.git.ref_write_json_cas(
        &state_ref,
        &transition.state.to_json_pretty(),
        state_oid.as_deref(),
        &commit_msg,
    )?;

    Ok(transition)
}

fn format_record_review_output(
    stdout: &mut dyn Write,
    parsed: &RecordReviewArgs,
    transition: &RecordReviewTransition,
) -> Result<(), CmdError> {
    if parsed.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("record-review"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(parsed.concert_id.as_str()),
        );
        obj.insert(
            String::from("train"),
            JsonValue::from(transition.train.slug.as_str()),
        );
        obj.insert(
            String::from("train_branch"),
            JsonValue::from(transition.train.branch.as_str()),
        );
        obj.insert(
            String::from("reviewer"),
            JsonValue::from(transition.review.reviewer.as_str()),
        );
        obj.insert(
            String::from("verdict"),
            JsonValue::from(transition.review.verdict.as_str()),
        );
        obj.insert(
            String::from("sha"),
            JsonValue::from(transition.review.sha.as_str()),
        );
        obj.insert(
            String::from("evidence"),
            JsonValue::from(transition.review.evidence.as_deref()),
        );
        obj.insert(
            String::from("recorded_at"),
            JsonValue::from(transition.review.recorded_at.as_str()),
        );
        obj.insert(String::from("review_current"), JsonValue::from(true));
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        let mut msg = format!(
            "Recorded review for train {} ({}) in concert {} (epoch {})\n  reviewer: {}\n  verdict:  {}\n  sha:      {}\n",
            transition.train.slug,
            transition.train.branch,
            parsed.concert_id,
            transition.state.epoch,
            transition.review.reviewer,
            transition.review.verdict,
            transition.review.sha,
        );
        if let Some(evidence) = &transition.review.evidence {
            let _ = writeln!(msg, "  evidence: {evidence}");
        }
        write_out(stdout, &msg)
    }
}

// ---------------------------------------------------------------------------
// check-gate
// ---------------------------------------------------------------------------

const GH_PR_GATE_QUERY: &str = "\
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      headRefOid
      reviewDecision
      commits(last: 1) {
        nodes {
          commit {
            statusCheckRollup {
              state
            }
          }
        }
      }
      reviewThreads(first: 100) {
        pageInfo { hasNextPage }
        nodes { isResolved isOutdated }
      }
      latestReviews(first: 100) {
        pageInfo { hasNextPage }
        nodes { state }
      }
    }
  }
}";

enum PrGateSource {
    None,
    File(PathBuf),
    LivePr(u64),
}

struct CheckGateArgs {
    concert_id: ConcertId,
    train_slug: TrainSlug,
    require_reviewers: Vec<String>,
    pr_source: PrGateSource,
    json_out: bool,
}

fn parse_positive_pr_number(raw: &str) -> Result<u64, CmdError> {
    let valid = !raw.is_empty()
        && raw.len() <= 9
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit());
    if !valid {
        return Err(CmdError::usage(format!(
            "check-gate: invalid --pr value '{raw}' (expected positive integer)"
        )));
    }
    raw.parse::<u64>().map_err(|_| {
        CmdError::usage(format!(
            "check-gate: invalid --pr value '{raw}' (expected positive integer)"
        ))
    })
}

fn parse_check_gate_args(args: &[String]) -> Result<Option<CheckGateArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut train_raw: Option<&str> = None;
    let mut require_reviewers: Vec<String> = Vec::new();
    let mut pr_raw: Option<&str> = None;
    let mut pr_gate_json_raw: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--train" => train_raw = Some(next_opt_value(args, &mut idx, "--train")?),
            "--require-reviewer" => {
                let raw = next_opt_value(args, &mut idx, "--require-reviewer")?.trim();
                if raw.is_empty() {
                    return Err(CmdError::usage(
                        "check-gate: --require-reviewer must not be empty",
                    ));
                }
                require_reviewers.push(raw.to_owned());
            }
            "--pr" => pr_raw = Some(next_opt_value(args, &mut idx, "--pr")?),
            "--pr-gate-json" => {
                pr_gate_json_raw = Some(next_opt_value(args, &mut idx, "--pr-gate-json")?);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "check-gate: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("check-gate: --concert is required"));
    };
    let Some(train_str) = train_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("check-gate: --train is required"));
    };

    if pr_raw.is_some() && pr_gate_json_raw.is_some() {
        return Err(CmdError::usage(
            "check-gate: --pr and --pr-gate-json are mutually exclusive",
        ));
    }

    let pr_source = if let Some(raw_num) = pr_raw {
        PrGateSource::LivePr(parse_positive_pr_number(raw_num)?)
    } else if let Some(raw_path) = pr_gate_json_raw {
        if raw_path.trim().is_empty() {
            return Err(CmdError::usage(
                "check-gate: --pr-gate-json must not be empty",
            ));
        }
        let path = PathBuf::from(raw_path);
        if !path.is_file() || File::open(&path).is_err() {
            return Err(CmdError::usage(format!(
                "check-gate: --pr-gate-json file not readable: {raw_path}"
            )));
        }
        PrGateSource::File(path)
    } else {
        PrGateSource::None
    };

    let concert_id = ConcertId::parse(cid_str)?;
    let train_slug = TrainSlug::normalize(&concert_id, train_str)?;
    Ok(Some(CheckGateArgs {
        concert_id,
        train_slug,
        require_reviewers,
        pr_source,
        json_out,
    }))
}

fn load_pr_gate_snapshot(
    rt: &RuntimeEnv,
    state: &ConcertState,
    source: &PrGateSource,
    cwd: &Path,
) -> Result<Option<PrGateSnapshot>, CmdError> {
    match source {
        PrGateSource::None => Ok(None),
        PrGateSource::File(path) => {
            let raw = fs::read_to_string(path).map_err(|err| {
                CmdError::usage(format!(
                    "check-gate: failed reading --pr-gate-json '{}': {err}",
                    path.display()
                ))
            })?;
            let snapshot = PrGateSnapshot::from_json_str(&raw).map_err(|err| {
                CmdError::domain(format!(
                    "check-gate: invalid --pr-gate-json '{}': {err}",
                    path.display()
                ))
            })?;
            Ok(Some(snapshot))
        }
        PrGateSource::LivePr(pr_num) => {
            let (owner, repo_name) = resolve_pr_repo_slug(rt, state, cwd)?;
            let raw = fetch_pr_graphql_json(cwd, &owner, &repo_name, *pr_num)?;
            let snapshot = PrGateSnapshot::from_json_str(&raw).map_err(|err| {
                CmdError::domain(format!(
                    "check-gate: invalid GitHub GraphQL response for PR #{pr_num}: {err}"
                ))
            })?;
            Ok(Some(snapshot))
        }
    }
}

fn resolve_pr_repo_slug(
    rt: &RuntimeEnv,
    state: &ConcertState,
    cwd: &Path,
) -> Result<(String, String), CmdError> {
    if let Some(repo) = &state.execution_repo
        && let Some((owner, name)) = repo.as_str().split_once('/')
    {
        return Ok((owner.to_owned(), name.to_owned()));
    }
    if let Some(dag_json) = rt.git.ref_read_json(&state.concert_id.dag_ref())?
        && let Ok(dag) = DagContainer::from_json_str(&dag_json)
        && let Some(repo_str) =
            dag.execution_repo
                .as_deref()
                .or(dag.dag.source.repository.as_deref())
        && let Some((owner, name)) = repo_str.split_once('/')
    {
        return Ok((owner.to_owned(), name.to_owned()));
    }

    let out = Command::new("gh")
        .current_dir(cwd)
        .args([
            "repo",
            "view",
            "--json",
            "nameWithOwner",
            "--jq",
            ".nameWithOwner",
        ])
        .output()
        .map_err(|err| map_gh_spawn_error(&err))?;
    if !out.status.success() {
        return Err(CmdError::domain(format!(
            "check-gate: cannot determine repository for --pr (gh repo view failed: {})",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let slug = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let Some((owner, name)) = slug.split_once('/') else {
        return Err(CmdError::domain(format!(
            "check-gate: unexpected repository slug from gh repo view: '{slug}'"
        )));
    };
    Ok((owner.to_owned(), name.to_owned()))
}

fn fetch_pr_graphql_json(
    cwd: &Path,
    owner: &str,
    repo_name: &str,
    pr_num: u64,
) -> Result<String, CmdError> {
    let out = Command::new("gh")
        .current_dir(cwd)
        .args([
            "api",
            "graphql",
            "-f",
            &format!("query={GH_PR_GATE_QUERY}"),
            "-F",
            &format!("owner={owner}"),
            "-F",
            &format!("name={repo_name}"),
            "-F",
            &format!("number={pr_num}"),
        ])
        .output()
        .map_err(|err| map_gh_spawn_error(&err))?;
    if !out.status.success() {
        return Err(CmdError::domain(format!(
            "check-gate: gh api graphql failed for {owner}/{repo_name}#{pr_num}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    String::from_utf8(out.stdout).map_err(|err| {
        CmdError::domain(format!(
            "check-gate: gh api graphql returned non-UTF-8 output: {err}"
        ))
    })
}

fn map_gh_spawn_error(err: &io::Error) -> CmdError {
    if err.kind() == io::ErrorKind::NotFound {
        CmdError::usage(
            "check-gate: missing required dependency: gh (install GitHub CLI or pass --pr-gate-json <file>)",
        )
    } else {
        CmdError::domain(format!("check-gate: failed to execute gh: {err}"))
    }
}

fn run_check_gate(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<u8, CmdError> {
    let Some(parsed) = parse_check_gate_args(args)? else {
        write_out(stdout, USAGE_CHECK_GATE)?;
        return Ok(0);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    rt.locks.check_available()?;

    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;
    let (_, state_json) = read_required_ref(
        &rt.git,
        &cid.state_ref(),
        format!("concert '{cid}' not found"),
    )?;
    let state = ConcertState::from_json_str(&state_json)?;
    let pr_snapshot = load_pr_gate_snapshot(&rt, &state, &parsed.pr_source, cwd)?;

    let live_head_sha = match find_active_or_inflight_train(&state, slug) {
        Some(train) => {
            let spec = format!("refs/heads/{}^{{commit}}", train.branch);
            match rt.git.ref_oid(&spec)? {
                Some(raw) => Some(Oid::parse(&raw)?),
                None => None,
            }
        }
        None => None,
    };

    let report = evaluate_train_gate(
        &state,
        slug,
        live_head_sha.as_ref(),
        &parsed.require_reviewers,
        pr_snapshot.as_ref(),
    );

    format_check_gate_output(stdout, &report, parsed.json_out)?;
    Ok(if report.ok { 0 } else { EXIT_DOMAIN })
}

fn format_check_gate_output(
    stdout: &mut dyn Write,
    report: &TrainGateReport,
    json_out: bool,
) -> Result<(), CmdError> {
    if json_out {
        return write_json_line(stdout, &report.to_json());
    }
    let head_short = report
        .head_sha
        .as_ref()
        .map_or_else(|| String::from("-"), Oid::short);
    if report.ok {
        write_out(
            stdout,
            &format!(
                "Gate PASSED for train {} in concert {} (head {head_short})\n",
                report.train, report.concert_id
            ),
        )
    } else {
        let mut msg = format!(
            "Gate REFUSED for train {} in concert {} (head {head_short}):\n",
            report.train, report.concert_id
        );
        for refusal in &report.refusals {
            let _ = writeln!(msg, "  - [{}] {}", refusal.code, refusal.message);
        }
        write_out(stdout, &msg)
    }
}

// ---------------------------------------------------------------------------
// mark-landed
// ---------------------------------------------------------------------------

struct MarkLandedArgs {
    concert_id: ConcertId,
    train_slug: TrainSlug,
    base_ref: Option<String>,
    json_out: bool,
}

fn parse_mark_landed_args(args: &[String]) -> Result<Option<MarkLandedArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut train_raw: Option<&str> = None;
    let mut base_ref_raw: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--train" => train_raw = Some(next_opt_value(args, &mut idx, "--train")?),
            "--base-ref" => base_ref_raw = Some(next_opt_value(args, &mut idx, "--base-ref")?),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "mark-landed: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("mark-landed: --concert is required"));
    };
    let Some(train_str) = train_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("mark-landed: --train is required"));
    };
    let base_ref = match base_ref_raw {
        Some(raw) if raw.trim().is_empty() || raw.starts_with('-') => {
            return Err(CmdError::usage(format!(
                "mark-landed: invalid --base-ref value: {raw}"
            )));
        }
        Some(raw) => Some(raw.to_owned()),
        None => None,
    };
    let concert_id = ConcertId::parse(cid_str)?;
    let train_slug = TrainSlug::normalize(&concert_id, train_str)?;
    Ok(Some(MarkLandedArgs {
        concert_id,
        train_slug,
        base_ref,
        json_out,
    }))
}

struct ResolvedBaseRef {
    display_name: String,
    commit_oid: String,
}

fn try_resolve_commit(git: &GitAdapter, rev: &str) -> Result<Option<String>, CmdError> {
    match git.resolve_commit(rev, None) {
        Ok(oid) => Ok(Some(oid)),
        Err(GitError::CommandFailed { .. }) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn resolve_mark_landed_base_ref(
    git: &GitAdapter,
    state: &ConcertState,
    explicit_base_ref: Option<&str>,
) -> Result<ResolvedBaseRef, CmdError> {
    if let Some(raw) = explicit_base_ref {
        let Some(oid) = try_resolve_commit(git, raw)? else {
            return Err(CmdError::domain(format!(
                "mark-landed: cannot resolve --base-ref '{raw}' to a commit"
            )));
        };
        return Ok(ResolvedBaseRef {
            display_name: raw.to_owned(),
            commit_oid: oid,
        });
    }

    let base_branch = state.base_branch.trim();
    if base_branch.is_empty() {
        return Err(CmdError::domain(format!(
            "mark-landed: concert '{}' has no base_branch configured; pass --base-ref <ref>",
            state.concert_id
        )));
    }

    let local_head = format!("refs/heads/{base_branch}");
    if let Some(oid) = try_resolve_commit(git, &local_head)? {
        return Ok(ResolvedBaseRef {
            display_name: base_branch.to_owned(),
            commit_oid: oid,
        });
    }

    if !base_branch.starts_with('-')
        && let Some(oid) = try_resolve_commit(git, base_branch)?
    {
        return Ok(ResolvedBaseRef {
            display_name: base_branch.to_owned(),
            commit_oid: oid,
        });
    }

    if let Some(remote) = state.remote.as_deref().filter(|r| !r.is_empty()) {
        let remote_ref = format!("refs/remotes/{remote}/{base_branch}");
        if let Some(oid) = try_resolve_commit(git, &remote_ref)? {
            return Ok(ResolvedBaseRef {
                display_name: format!("{remote}/{base_branch}"),
                commit_oid: oid,
            });
        }
    }

    let origin_ref = format!("refs/remotes/origin/{base_branch}");
    if let Some(oid) = try_resolve_commit(git, &origin_ref)? {
        return Ok(ResolvedBaseRef {
            display_name: format!("origin/{base_branch}"),
            commit_oid: oid,
        });
    }

    Err(CmdError::domain(format!(
        "mark-landed: cannot resolve base ref '{base_branch}' (or 'origin/{base_branch}') to a commit"
    )))
}

fn probe_commit_ancestry(
    git: &GitAdapter,
    candidate_rev: &str,
    target_oid: &str,
) -> Result<AncestryProbe, CmdError> {
    if candidate_rev.is_empty() || candidate_rev.starts_with('-') {
        return Ok(AncestryProbe::MissingCommit);
    }
    let Some(resolved_oid) = try_resolve_commit(git, candidate_rev)? else {
        return Ok(AncestryProbe::MissingCommit);
    };
    if git.is_ancestor(&resolved_oid, target_oid, None)? {
        Ok(AncestryProbe::Ancestor)
    } else {
        Ok(AncestryProbe::NotAncestor {
            resolved_oid: Some(resolved_oid),
        })
    }
}

fn execute_mark_landed(
    rt: &RuntimeEnv,
    parsed: &MarkLandedArgs,
) -> Result<(String, u64), CmdError> {
    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;
    let state_ref = cid.state_ref();
    let (state_oid, state_json) =
        read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
    let state = ConcertState::from_json_str(&state_json)?;

    let plan = plan_mark_landed_ancestry(&state, slug).map_err(|err| match err {
        DomainError::TrainNotFound { concert_id, slug } => CmdError::domain(format!(
            "mark-landed: train '{slug}' not found in concert '{concert_id}'"
        )),
        other => CmdError::from(other),
    })?;

    let base_ref = resolve_mark_landed_base_ref(&rt.git, &state, parsed.base_ref.as_deref())?;
    verify_mark_landed_ancestry(cid, &plan, &base_ref.display_name, |rev| {
        probe_commit_ancestry(&rt.git, rev, &base_ref.commit_oid)
    })??;

    let train_tip_oid = if state.effective_review_policy().enabled {
        let train_ref = format!("refs/heads/{}", plan.train_branch);
        try_resolve_commit(&rt.git, &train_ref)?
            .map(|sha| Oid::parse(&sha))
            .transpose()?
    } else {
        None
    };
    validate_mark_landed_review_gate(
        &state,
        &plan.train_slug,
        &plan.train_branch,
        train_tip_oid.as_ref(),
    )?;

    let now = rt.clock.now_iso();
    let transition = apply_mark_landed(
        &state,
        &MarkLandedInput {
            train_slug: slug.clone(),
            now: now.clone(),
        },
    )
    .map_err(|err| match err {
        DomainError::TrainNotFound { concert_id, slug } => CmdError::domain(format!(
            "mark-landed: train '{slug}' not found in concert '{concert_id}'"
        )),
        other => CmdError::from(other),
    })?;

    let commit_msg = format!(
        "symphony({cid}): mark-landed train {slug} epoch={}",
        transition.state.epoch
    );
    let train_ref = format!("refs/heads/{}", plan.train_branch);
    let verify_refs: Vec<(&str, &str)> = match &train_tip_oid {
        Some(tip) => vec![(train_ref.as_str(), tip.as_str())],
        None => Vec::new(),
    };
    rt.git.ref_write_json_cas_with_verify(
        &state_ref,
        &transition.state.to_json_pretty(),
        state_oid.as_deref(),
        &commit_msg,
        &verify_refs,
    )?;
    Ok((now, transition.state.epoch))
}

fn run_mark_landed(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_mark_landed_args(args)? else {
        return write_out(stdout, USAGE_MARK_LANDED);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;

    let (now, new_epoch) = with_locked(
        &rt.locks,
        format!("mark-landed {cid}/{slug}"),
        vec![format!("symphony/concerts/{cid}/state")],
        || execute_mark_landed(&rt, &parsed),
    )?;

    if parsed.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("mark-landed"));
        obj.insert(String::from("concert_id"), JsonValue::from(cid.as_str()));
        obj.insert(String::from("train"), JsonValue::from(slug.as_str()));
        obj.insert(String::from("landed_at"), JsonValue::from(now));
        obj.insert(String::from("epoch"), JsonValue::from(new_epoch));
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        write_out(
            stdout,
            &format!("Marked train {slug} landed in concert {cid} (epoch {new_epoch})\n"),
        )
    }
}

// ---------------------------------------------------------------------------
// eject
// ---------------------------------------------------------------------------

struct EjectArgs {
    concert_id: ConcertId,
    train_slug: TrainSlug,
    issue_raw: String,
    issue_selector: IssueSelector,
    merge_sha: String,
    reason: String,
    json_out: bool,
}

fn parse_eject_args(args: &[String]) -> Result<Option<EjectArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut train_raw: Option<&str> = None;
    let mut issue_raw: Option<&str> = None;
    let mut merge_sha: Option<&str> = None;
    let mut reason: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--train" => train_raw = Some(next_opt_value(args, &mut idx, "--train")?),
            "--issue" => issue_raw = Some(next_opt_value(args, &mut idx, "--issue")?),
            "--merge-sha" => merge_sha = Some(next_opt_value(args, &mut idx, "--merge-sha")?),
            "--reason" => reason = Some(next_opt_value(args, &mut idx, "--reason")?),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => return Err(CmdError::usage(format!("eject: unknown option: {other}"))),
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("eject: --concert is required"));
    };
    let Some(train_str) = train_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("eject: --train is required"));
    };
    let Some(issue_str) = issue_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("eject: --issue is required"));
    };
    let Some(merge_str) = merge_sha.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("eject: --merge-sha is required"));
    };
    let Some(reason_str) = reason.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("eject: --reason is required"));
    };

    let concert_id = ConcertId::parse(cid_str)?;
    let issue_selector = IssueSelector::parse(issue_str)?;
    let train_slug = TrainSlug::normalize(&concert_id, train_str)?;
    Ok(Some(EjectArgs {
        concert_id,
        train_slug,
        issue_raw: issue_str.to_owned(),
        issue_selector,
        merge_sha: merge_str.to_owned(),
        reason: reason_str.to_owned(),
        json_out,
    }))
}

struct EjectOutcome {
    canonical_issue: IssueId,
    merge_sha: Oid,
    revert_sha: Oid,
    transition: symphony_core::state::EjectTransition,
}

fn run_eject(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_eject_args(args)? else {
        return write_out(stdout, USAGE_EJECT);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;

    let outcome = with_locked(
        &rt.locks,
        format!("eject {cid} {} from {slug}", parsed.issue_raw),
        vec![
            String::from(".git/"),
            String::from("symphony/claims/"),
            format!("symphony/concerts/{cid}/state"),
            format!("symphony/concerts/{cid}/discoveries"),
        ],
        || execute_eject(&rt, &parsed),
    )?;

    format_eject_output(stdout, &parsed, &outcome)
}

fn execute_eject(rt: &RuntimeEnv, parsed: &EjectArgs) -> Result<EjectOutcome, CmdError> {
    let cid = &parsed.concert_id;
    let slug = &parsed.train_slug;
    let state_ref = cid.state_ref();
    let dag_ref = cid.dag_ref();
    let disc_ref = cid.discoveries_ref();

    let (state_oid, state_json) =
        read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
    let (_, dag_json) = read_required_ref(
        &rt.git,
        &dag_ref,
        format!("dag ref missing for concert '{cid}'"),
    )?;
    let (disc_oid, disc_json) = read_required_ref(
        &rt.git,
        &disc_ref,
        format!("discoveries ref missing for concert '{cid}'"),
    )?;

    let state = ConcertState::from_json_str(&state_json)?;
    let dag_container = DagContainer::from_json_str(&dag_json)?;
    let disc = DiscoveriesContainer::from_json_str(&disc_json)?;
    let all_claims = list_all_claims(&rt.git, state.remote.as_deref())?;

    let canonical_issue = resolve_issue_selector(
        &dag_container,
        Some(&state),
        &all_claims,
        &parsed.issue_selector,
    )?;

    let train_info = find_active_or_inflight_train(&state, slug)
        .filter(|train| Path::new(&train.worktree).is_dir())
        .ok_or_else(|| {
            CmdError::domain(format!(
                "eject: worktree for train '{slug}' not found (run resume first)"
            ))
        })?;
    let train_wt = Path::new(&train_info.worktree);
    if !rt.git.is_worktree_clean(train_wt)? {
        return Err(CmdError::domain(format!(
            "eject: train worktree {} is not clean",
            train_info.worktree
        )));
    }

    let train_ref = format!("refs/heads/{}", train_info.branch);
    let train_tip = rt.git.resolve_commit(&train_ref, None)?;
    let full_merge_oid =
        verify_merge_commit_on_train(&rt.git, train_wt, &train_ref, &train_tip, &parsed.merge_sha)?;

    let validation_state =
        resolve_boarding_shas_for_eject(&rt.git, train_wt, &state, slug, &canonical_issue)?;
    validate_eject_boarding(&validation_state, slug, &canonical_issue, &full_merge_oid)?;
    rt.git.verify_checkout(train_wt, &train_ref, &train_tip)?;

    let revert_sha_str = rt
        .git
        .revert_merge_commit(train_wt, full_merge_oid.as_str())
        .map_err(|err| match err {
            GitError::RevertConflict { .. } => CmdError::domain(format!(
                "eject: revert of {} conflicted on {}; aborted cleanly",
                parsed.merge_sha, train_info.branch
            )),
            other => CmdError::from(other),
        })?;
    let revert_oid = Oid::parse(&revert_sha_str)?;

    let mut apply_state = state;
    normalize_target_boarding_sha(&mut apply_state, slug, &canonical_issue, &full_merge_oid);

    let transition = apply_eject(
        &dag_container,
        &apply_state,
        &disc,
        &all_claims,
        &EjectInput {
            train_slug: slug.clone(),
            issue: canonical_issue.clone(),
            merge_sha: full_merge_oid.clone(),
            revert_sha: revert_oid.clone(),
            reason: parsed.reason.clone(),
            now: rt.clock.now_iso(),
        },
    )?;

    rt.git.ref_write_json_cas(
        &disc_ref,
        &transition.discoveries.to_json().to_pretty_string(),
        disc_oid.as_deref(),
        &format!(
            "symphony({cid}): eject discovery {} for {canonical_issue}",
            transition.ticket.id
        ),
    )?;
    rt.git.ref_write_json_cas(
        &state_ref,
        &transition.state.to_json_pretty(),
        state_oid.as_deref(),
        &format!(
            "symphony({cid}): eject {canonical_issue} from {slug} epoch={}",
            transition.state.epoch
        ),
    )?;

    Ok(EjectOutcome {
        canonical_issue,
        merge_sha: full_merge_oid,
        revert_sha: revert_oid,
        transition,
    })
}

fn find_active_or_inflight_train<'a>(
    state: &'a ConcertState,
    slug: &TrainSlug,
) -> Option<&'a TrainInfo> {
    if state.active_train.slug == *slug {
        return Some(&state.active_train);
    }
    state.in_flight_trains.iter().find(|t| t.slug == *slug)
}

fn verify_merge_commit_on_train(
    git: &GitAdapter,
    train_wt: &Path,
    train_branch: &str,
    train_tip: &str,
    raw_merge_sha: &str,
) -> Result<Oid, CmdError> {
    let Ok(full_sha) = git.resolve_commit(raw_merge_sha, Some(train_wt)) else {
        return Err(CmdError::domain(format!(
            "eject: invalid merge commit: {raw_merge_sha}"
        )));
    };
    let parents = git.commit_parents(&full_sha, Some(train_wt))?;
    if parents.len() < 2 {
        return Err(CmdError::domain(format!(
            "eject: {raw_merge_sha} is not a merge commit (missing second parent for -m 1)"
        )));
    }
    if !git.is_ancestor(&full_sha, train_tip, Some(train_wt))? {
        return Err(CmdError::domain(format!(
            "eject: {raw_merge_sha} is not an ancestor of train {train_branch}"
        )));
    }
    Ok(Oid::parse(&full_sha)?)
}

fn resolve_boarding_shas_for_eject(
    git: &GitAdapter,
    train_wt: &Path,
    state: &ConcertState,
    train_slug: &TrainSlug,
    canonical_issue: &IssueId,
) -> Result<ConcertState, CmdError> {
    let mut cloned = state.clone();
    let norm = canonical_issue.normalized();
    if let Some(entries) = cloned.train_issues.get_mut(train_slug.as_str()) {
        for entry in entries.iter_mut() {
            let Some(raw_sha) = entry.merge_sha.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            match git.resolve_commit(raw_sha, Some(train_wt)) {
                Ok(full) => entry.merge_sha = Some(full),
                Err(_) if normalize_issue_key(&entry.issue) == norm => {
                    return Err(CmdError::domain(format!(
                        "eject: recorded merge_sha '{raw_sha}' for '{canonical_issue}' on train '{train_slug}' cannot be resolved to a commit"
                    )));
                }
                Err(_) => {}
            }
        }
    }
    Ok(cloned)
}

fn normalize_target_boarding_sha(
    state: &mut ConcertState,
    train_slug: &TrainSlug,
    canonical_issue: &IssueId,
    full_merge_oid: &Oid,
) {
    let norm = canonical_issue.normalized();
    if let Some(entries) = state.train_issues.get_mut(train_slug.as_str()) {
        for entry in entries.iter_mut() {
            if normalize_issue_key(&entry.issue) == norm {
                entry.merge_sha = Some(full_merge_oid.as_str().to_owned());
            }
        }
    }
}

fn format_eject_output(
    stdout: &mut dyn Write,
    parsed: &EjectArgs,
    outcome: &EjectOutcome,
) -> Result<(), CmdError> {
    let tr = &outcome.transition;
    if parsed.json_out {
        let holds_obj: JsonObject = tr
            .state
            .ejection_holds
            .iter()
            .map(|(k, v)| (k.clone(), v.to_json()))
            .collect();
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("eject"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(parsed.concert_id.as_str()),
        );
        obj.insert(
            String::from("train"),
            JsonValue::from(parsed.train_slug.as_str()),
        );
        obj.insert(
            String::from("train_branch"),
            JsonValue::from(tr.train_branch.as_str()),
        );
        obj.insert(
            String::from("issue"),
            JsonValue::from(outcome.canonical_issue.as_str()),
        );
        obj.insert(
            String::from("merge_sha"),
            JsonValue::from(outcome.merge_sha.as_str()),
        );
        obj.insert(
            String::from("revert_sha"),
            JsonValue::from(outcome.revert_sha.as_str()),
        );
        obj.insert(
            String::from("ticket_id"),
            JsonValue::from(tr.ticket.id.as_str()),
        );
        obj.insert(String::from("epoch"), JsonValue::from(tr.state.epoch));
        obj.insert(
            String::from("impacted_downstream"),
            json_str_array(&tr.impacted_downstream),
        );
        obj.insert(
            String::from("impacted_merged"),
            json_str_array(&tr.impacted_merged),
        );
        obj.insert(
            String::from("impacted_claimed"),
            json_str_array(&tr.impacted_claimed),
        );
        obj.insert(
            String::from("impacted_foreign_claimed"),
            json_str_array(&tr.impacted_foreign_claimed),
        );
        obj.insert(String::from("ejection_holds"), JsonValue::Object(holds_obj));
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        let merged_str = join_or_none(&tr.impacted_merged);
        let claimed_str = join_or_none(&tr.impacted_claimed);
        let hold_keys: Vec<String> = tr.state.ejection_holds.keys().cloned().collect();
        let holds_str = join_or_none(&hold_keys);
        let text = format!(
            "Ejected {} from {} (revert {}, ticket {}, epoch {})\n  impacted_merged:  {merged_str}\n  impacted_claimed: {claimed_str}\n  ejection_holds:   {holds_str}\n",
            outcome.canonical_issue,
            tr.train_branch,
            outcome.revert_sha.short(),
            tr.ticket.id,
            tr.state.epoch
        );
        write_out(stdout, &text)
    }
}

// ---------------------------------------------------------------------------
// reconcile
// ---------------------------------------------------------------------------

struct ReconcileArgs {
    concert_id: ConcertId,
    issue_raw: String,
    issue_selector: IssueSelector,
    reason: Option<String>,
    json_out: bool,
}

fn parse_reconcile_args(args: &[String]) -> Result<Option<ReconcileArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut issue_raw: Option<&str> = None;
    let mut reason: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--issue" => issue_raw = Some(next_opt_value(args, &mut idx, "--issue")?),
            "--reason" => reason = Some(next_opt_value(args, &mut idx, "--reason")?),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "reconcile: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("reconcile: --concert is required"));
    };
    let Some(issue_str) = issue_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("reconcile: --issue is required"));
    };

    let concert_id = ConcertId::parse(cid_str)?;
    let issue_selector = IssueSelector::parse(issue_str)?;
    Ok(Some(ReconcileArgs {
        concert_id,
        issue_raw: issue_str.to_owned(),
        issue_selector,
        reason: reason.filter(|s| !s.is_empty()).map(str::to_owned),
        json_out,
    }))
}

fn run_reconcile(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_reconcile_args(args)? else {
        return write_out(stdout, USAGE_RECONCILE);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;

    let (canonical_issue, transition) = with_locked(
        &rt.locks,
        format!("reconcile {cid} {}", parsed.issue_raw),
        vec![format!("symphony/concerts/{cid}/state")],
        || execute_reconcile(&rt, &parsed),
    )?;

    format_reconcile_output(stdout, &parsed, &canonical_issue, &transition)
}

fn execute_reconcile(
    rt: &RuntimeEnv,
    parsed: &ReconcileArgs,
) -> Result<(IssueId, symphony_core::state::ReconcileTransition), CmdError> {
    let cid = &parsed.concert_id;
    let state_ref = cid.state_ref();
    let dag_ref = cid.dag_ref();
    let (state_oid, state_json) =
        read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
    let (_, dag_json) = read_required_ref(
        &rt.git,
        &dag_ref,
        format!("dag ref missing for concert '{cid}'"),
    )?;
    let state = ConcertState::from_json_str(&state_json)?;
    let dag_container = DagContainer::from_json_str(&dag_json)?;
    let all_claims = list_all_claims(&rt.git, state.remote.as_deref())?;
    let other_merged = list_other_concerts_merged(&rt.git, cid)?;
    let canonical = resolve_issue_selector(
        &dag_container,
        Some(&state),
        &all_claims,
        &parsed.issue_selector,
    )?;

    let tr = apply_reconcile(
        &dag_container,
        &state,
        &all_claims,
        &other_merged,
        &ReconcileInput {
            issue: canonical.clone(),
            reason: parsed.reason.clone(),
            now: rt.clock.now_iso(),
        },
    )
    .map_err(|err| match err {
        DomainError::PrerequisitesUnsatisfied { issue, unsatisfied } => CmdError::domain(format!(
            "reconcile refused for '{issue}': prerequisite(s) still unsatisfied or held: {}",
            unsatisfied.join(", ")
        )),
        other => CmdError::from(other),
    })?;

    rt.git.ref_write_json_cas(
        &state_ref,
        &tr.state.to_json_pretty(),
        state_oid.as_deref(),
        &format!(
            "symphony({cid}): reconcile {canonical} epoch={}",
            tr.state.epoch
        ),
    )?;
    Ok((canonical, tr))
}

fn format_reconcile_output(
    stdout: &mut dyn Write,
    parsed: &ReconcileArgs,
    canonical_issue: &IssueId,
    transition: &symphony_core::state::ReconcileTransition,
) -> Result<(), CmdError> {
    let cid = &parsed.concert_id;
    if parsed.json_out {
        let unlocked_json: Vec<JsonValue> = transition
            .newly_unlocked
            .iter()
            .map(symphony_core::graph::FrontierEntry::to_json)
            .collect();
        let remaining_u64 = u64::try_from(transition.frontier_remaining).unwrap_or(u64::MAX);
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("reconcile"));
        obj.insert(String::from("concert_id"), JsonValue::from(cid.as_str()));
        obj.insert(
            String::from("issue"),
            JsonValue::from(canonical_issue.as_str()),
        );
        obj.insert(
            String::from("reason"),
            JsonValue::from(parsed.reason.as_deref()),
        );
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        obj.insert(
            String::from("newly_unlocked"),
            JsonValue::Array(unlocked_json),
        );
        obj.insert(
            String::from("frontier_remaining"),
            JsonValue::from(remaining_u64),
        );
        obj.insert(
            String::from("remaining_ejection_holds"),
            json_str_array(&transition.remaining_ejection_holds),
        );
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        let unlocked_ids: Vec<String> = transition
            .newly_unlocked
            .iter()
            .map(|e| e.id.clone())
            .collect();
        let text = format!(
            "Reconciled {canonical_issue} in concert {cid} (epoch {})\n  newly_unlocked:           {}\n  remaining_ejection_holds: {}\n",
            transition.state.epoch,
            join_or_none(&unlocked_ids),
            join_or_none(&transition.remaining_ejection_holds)
        );
        write_out(stdout, &text)
    }
}

// ---------------------------------------------------------------------------
// discoveries
// ---------------------------------------------------------------------------

struct DiscoveriesArgs {
    concert_id: ConcertId,
    status_filter: DiscoveryFilter,
    status_label: &'static str,
    json_out: bool,
}

fn parse_discoveries_args(args: &[String]) -> Result<Option<DiscoveriesArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut status_raw: &str = "all";
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--status" => status_raw = next_opt_value(args, &mut idx, "--status")?,
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "discoveries: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("discoveries: --concert is required"));
    };
    let concert_id = ConcertId::parse(cid_str)?;
    let (status_filter, status_label) = match status_raw {
        "all" => (DiscoveryFilter::All, "all"),
        "open" => (DiscoveryFilter::Open, "open"),
        "resolved" => (DiscoveryFilter::Resolved, "resolved"),
        other => {
            return Err(CmdError::usage(format!(
                "discoveries: invalid --status: {other}"
            )));
        }
    };

    Ok(Some(DiscoveriesArgs {
        concert_id,
        status_filter,
        status_label,
        json_out,
    }))
}

fn run_discoveries(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_discoveries_args(args)? else {
        return write_out(stdout, USAGE_DISCOVERIES);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    rt.locks.check_available()?;

    let cid = &parsed.concert_id;
    let (_, disc_json) = read_required_ref(
        &rt.git,
        &cid.discoveries_ref(),
        format!("concert '{cid}' not found"),
    )?;
    let disc = DiscoveriesContainer::from_json_str(&disc_json)?;
    let filtered = filter_discoveries(&disc, parsed.status_filter);

    if parsed.json_out {
        let arr: Vec<JsonValue> = filtered.iter().map(|t| t.to_json()).collect();
        write_json_line(stdout, &JsonValue::Array(arr))
    } else if filtered.is_empty() {
        write_out(
            stdout,
            &format!(
                "No discoveries ({}) for concert {cid}\n",
                parsed.status_label
            ),
        )
    } else {
        let mut out = String::new();
        for t in filtered {
            let issue_disp = t.issue.as_deref().unwrap_or("-");
            let _ = writeln!(
                out,
                "{} [{}] ({}) {issue_disp}: {}",
                t.id, t.status, t.kind, t.reason
            );
        }
        write_out(stdout, &out)
    }
}

// ---------------------------------------------------------------------------
// discovery-add
// ---------------------------------------------------------------------------

struct DiscoveryAddArgs {
    concert_id: ConcertId,
    issue_selector: Option<IssueSelector>,
    kind: DiscoveryKind,
    reason: String,
    evidence_file: Option<String>,
    json_out: bool,
}

fn parse_discovery_add_args(args: &[String]) -> Result<Option<DiscoveryAddArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut issue_raw: Option<&str> = None;
    let mut kind_raw: Option<&str> = None;
    let mut reason_raw: Option<&str> = None;
    let mut evidence_raw: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--issue" => issue_raw = Some(next_opt_value(args, &mut idx, "--issue")?),
            "--kind" => kind_raw = Some(next_opt_value(args, &mut idx, "--kind")?),
            "--reason" => reason_raw = Some(next_opt_value(args, &mut idx, "--reason")?),
            "--evidence" => evidence_raw = Some(next_opt_value(args, &mut idx, "--evidence")?),
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "discovery-add: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("discovery-add: --concert is required"));
    };
    let Some(kind_str) = kind_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("discovery-add: --kind is required"));
    };
    let Some(reason_str) = reason_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("discovery-add: --reason is required"));
    };

    let concert_id = ConcertId::parse(cid_str)?;
    let kind = DiscoveryKind::parse(kind_str)?;
    let issue_selector = match issue_raw.filter(|s| !s.is_empty()) {
        Some(raw) => Some(IssueSelector::parse(raw)?),
        None => None,
    };
    let evidence_file = evidence_raw.filter(|s| !s.is_empty()).map(str::to_owned);
    if let Some(path) = &evidence_file {
        verify_readable_file(path)?;
    }

    Ok(Some(DiscoveryAddArgs {
        concert_id,
        issue_selector,
        kind,
        reason: reason_str.to_owned(),
        evidence_file,
        json_out,
    }))
}

fn verify_readable_file(path: &str) -> Result<(), CmdError> {
    let file = File::open(path).map_err(|_| {
        CmdError::usage(format!("discovery-add: evidence file not readable: {path}"))
    })?;
    let meta = file.metadata().map_err(|_| {
        CmdError::usage(format!("discovery-add: evidence file not readable: {path}"))
    })?;
    if meta.is_dir() {
        return Err(CmdError::usage(format!(
            "discovery-add: evidence file not readable: {path}"
        )));
    }
    Ok(())
}

fn read_evidence_capped(path: &str) -> Result<Option<String>, CmdError> {
    let file = File::open(path).map_err(|_| {
        CmdError::usage(format!("discovery-add: evidence file not readable: {path}"))
    })?;
    let mut buf = Vec::new();
    file.take(MAX_EVIDENCE_BYTES)
        .read_to_end(&mut buf)
        .map_err(|_| {
            CmdError::usage(format!("discovery-add: evidence file not readable: {path}"))
        })?;
    if buf.is_empty() {
        Ok(None)
    } else {
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }
}

fn run_discovery_add(args: &[String], cwd: &Path, stdout: &mut dyn Write) -> Result<(), CmdError> {
    let Some(parsed) = parse_discovery_add_args(args)? else {
        return write_out(stdout, USAGE_DISCOVERY_ADD);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;

    let transition = with_locked(
        &rt.locks,
        format!("discovery-add concert {cid}"),
        vec![
            format!("symphony/concerts/{cid}/discoveries"),
            format!("symphony/concerts/{cid}/state"),
        ],
        || {
            let state_ref = cid.state_ref();
            let dag_ref = cid.dag_ref();
            let disc_ref = cid.discoveries_ref();
            let (state_oid, state_json) =
                read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
            let (_, dag_json) = read_required_ref(
                &rt.git,
                &dag_ref,
                format!("dag ref missing for concert '{cid}'"),
            )?;
            let (disc_oid, disc_json) = read_required_ref(
                &rt.git,
                &disc_ref,
                format!("discoveries ref missing for concert '{cid}'"),
            )?;

            let state = ConcertState::from_json_str(&state_json)?;
            let dag_container = DagContainer::from_json_str(&dag_json)?;
            let disc = DiscoveriesContainer::from_json_str(&disc_json)?;

            let canonical_issue = match &parsed.issue_selector {
                Some(sel) => {
                    let local_claims = list_all_claims(&rt.git, None)?;
                    Some(resolve_issue_selector(
                        &dag_container,
                        Some(&state),
                        &local_claims,
                        sel,
                    )?)
                }
                None => None,
            };

            let evidence = match &parsed.evidence_file {
                Some(path) => read_evidence_capped(path)?,
                None => None,
            };

            let tr = apply_discovery_add(
                &state,
                &disc,
                &DiscoveryAddInput {
                    issue: canonical_issue,
                    kind: parsed.kind,
                    reason: parsed.reason.clone(),
                    evidence,
                    now: rt.clock.now_iso(),
                },
            );

            rt.git.ref_write_json_cas(
                &disc_ref,
                &tr.discoveries.to_json().to_pretty_string(),
                disc_oid.as_deref(),
                &format!("symphony({cid}): discovery {}", tr.ticket.id),
            )?;
            rt.git.ref_write_json_cas(
                &state_ref,
                &tr.state.to_json_pretty(),
                state_oid.as_deref(),
                &format!(
                    "symphony({cid}): discovery {} epoch={}",
                    tr.ticket.id, tr.state.epoch
                ),
            )?;
            Ok(tr)
        },
    )?;

    if parsed.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("discovery-add"));
        obj.insert(String::from("concert_id"), JsonValue::from(cid.as_str()));
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        obj.insert(String::from("ticket"), transition.ticket.to_json());
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        write_out(
            stdout,
            &format!(
                "Added discovery {} ({}) to concert {cid} (epoch {})\n",
                transition.ticket.id, parsed.kind, transition.state.epoch
            ),
        )
    }
}

// ---------------------------------------------------------------------------
// discovery-resolve (alias: discovery-ack)
// ---------------------------------------------------------------------------

struct DiscoveryResolveArgs {
    concert_id: ConcertId,
    ticket_id: String,
    resolution: String,
    json_out: bool,
}

fn parse_discovery_resolve_args(args: &[String]) -> Result<Option<DiscoveryResolveArgs>, CmdError> {
    let mut concert_raw: Option<&str> = None;
    let mut ticket_raw: Option<&str> = None;
    let mut resolution_raw: Option<&str> = None;
    let mut json_out = false;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--concert" => concert_raw = Some(next_opt_value(args, &mut idx, "--concert")?),
            "--id" => ticket_raw = Some(next_opt_value(args, &mut idx, "--id")?),
            "--resolution" => {
                resolution_raw = Some(next_opt_value(args, &mut idx, "--resolution")?);
            }
            "--json" => {
                json_out = true;
                idx = idx.saturating_add(1);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CmdError::usage(format!(
                    "discovery-resolve: unknown option: {other}"
                )));
            }
        }
    }

    let Some(cid_str) = concert_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("discovery-resolve: --concert is required"));
    };
    let Some(ticket_str) = ticket_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage("discovery-resolve: --id is required"));
    };
    let Some(res_str) = resolution_raw.filter(|s| !s.is_empty()) else {
        return Err(CmdError::usage(
            "discovery-resolve: --resolution is required",
        ));
    };

    let concert_id = ConcertId::parse(cid_str)?;
    Ok(Some(DiscoveryResolveArgs {
        concert_id,
        ticket_id: ticket_str.to_owned(),
        resolution: res_str.to_owned(),
        json_out,
    }))
}

fn run_discovery_resolve(
    args: &[String],
    cwd: &Path,
    stdout: &mut dyn Write,
) -> Result<(), CmdError> {
    let Some(parsed) = parse_discovery_resolve_args(args)? else {
        return write_out(stdout, USAGE_DISCOVERY_RESOLVE);
    };
    let rt = RuntimeEnv::discover(cwd)?;
    let cid = &parsed.concert_id;
    let tid = &parsed.ticket_id;

    let transition = with_locked(
        &rt.locks,
        format!("discovery-resolve {cid}/{tid}"),
        vec![
            format!("symphony/concerts/{cid}/discoveries"),
            format!("symphony/concerts/{cid}/state"),
        ],
        || {
            let state_ref = cid.state_ref();
            let disc_ref = cid.discoveries_ref();
            let (state_oid, state_json) =
                read_required_ref(&rt.git, &state_ref, format!("concert '{cid}' not found"))?;
            let (disc_oid, disc_json) = read_required_ref(
                &rt.git,
                &disc_ref,
                format!("discoveries ref missing for concert '{cid}'"),
            )?;

            let state = ConcertState::from_json_str(&state_json)?;
            let disc = DiscoveriesContainer::from_json_str(&disc_json)?;
            let tr = apply_discovery_resolve(
                &state,
                &disc,
                &DiscoveryResolveInput {
                    ticket_id: tid.clone(),
                    resolution: parsed.resolution.clone(),
                    now: rt.clock.now_iso(),
                },
            )?;

            rt.git.ref_write_json_cas(
                &disc_ref,
                &tr.discoveries.to_json().to_pretty_string(),
                disc_oid.as_deref(),
                &format!("symphony({cid}): resolve discovery {tid}"),
            )?;
            rt.git.ref_write_json_cas(
                &state_ref,
                &tr.state.to_json_pretty(),
                state_oid.as_deref(),
                &format!(
                    "symphony({cid}): resolve discovery {tid} epoch={}",
                    tr.state.epoch
                ),
            )?;
            Ok(tr)
        },
    )?;

    if parsed.json_out {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("discovery-resolve"));
        obj.insert(String::from("concert_id"), JsonValue::from(cid.as_str()));
        obj.insert(
            String::from("epoch"),
            JsonValue::from(transition.state.epoch),
        );
        obj.insert(String::from("ticket"), transition.ticket.to_json());
        write_json_line(stdout, &JsonValue::Object(obj))
    } else {
        write_out(
            stdout,
            &format!(
                "Resolved discovery {tid} in concert {cid} (epoch {})\n",
                transition.state.epoch
            ),
        )
    }
}

fn json_str_array(items: &[String]) -> JsonValue {
    JsonValue::Array(items.iter().map(|s| JsonValue::from(s.as_str())).collect())
}

fn join_or_none(items: &[String]) -> String {
    if items.is_empty() {
        String::from("none")
    } else {
        items.join(", ")
    }
}
