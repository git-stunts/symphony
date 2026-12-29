//! Typed error hierarchy and exit-code mappings for `symphony-core`.

use std::fmt;

/// Canonical CLI exit codes for domain vs usage errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    /// Operational or domain precondition failure (exit 1).
    Domain = 1,
    /// Invalid CLI arguments, malformed inputs, or missing dependency (exit 2).
    Usage = 2,
}

impl ExitCode {
    /// Returns the numeric process exit code.
    pub const fn code(self) -> i32 {
        match self {
            Self::Domain => 1,
            Self::Usage => 2,
        }
    }
}

/// Invalid caller input, identifier, selector, or malformed schema error (exit 2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UsageError {
    /// Invalid concert identifier.
    InvalidConcertId {
        /// The raw rejected concert identifier.
        value: String,
    },
    /// Invalid train slug.
    InvalidTrainSlug {
        /// The raw rejected train slug.
        value: String,
    },
    /// Invalid `owner/repo` repository slug.
    InvalidRepoSlug {
        /// The raw rejected repository slug.
        value: String,
    },
    /// Invalid issue identifier or selector.
    InvalidIssueId {
        /// The raw rejected issue identifier.
        value: String,
    },
    /// Invalid discovery ticket kind.
    InvalidDiscoveryKind {
        /// The raw rejected kind string.
        value: String,
    },
    /// Invalid Git object ID (must be 40 or 64 lowercase hex characters).
    InvalidOid {
        /// The raw rejected object ID.
        value: String,
    },
    /// Invalid encoded Git ref segment.
    InvalidRefSlug {
        /// The raw rejected ref segment.
        value: String,
    },
    /// Invalid `--sem-capacity` specification.
    InvalidSemaphoreCapacity {
        /// The raw rejected capacity argument.
        value: String,
    },
    /// Invalid `--max-in-flight-trains` specification.
    InvalidMaxInFlightTrains {
        /// The raw rejected limit argument.
        value: String,
    },
    /// Invalid train boarding limit value (`--train-max-issues`, `--train-max-files`,
    /// `--train-max-lines`, or `--train-max`).
    InvalidTrainLimit {
        /// Flag or field label (e.g. `--train-max-issues`).
        flag: String,
        /// The raw rejected value.
        value: String,
    },
    /// Invalid review policy configuration (`--require-review` / `--no-review-gate`).
    InvalidReviewPolicy {
        /// Human-readable validation failure detail.
        detail: String,
    },
    /// Ambiguous bare numeric issue selector matching multiple qualified issues.
    AmbiguousIssueSelector {
        /// The raw selector provided by the caller.
        raw: String,
        /// The parsed issue number.
        issue_num: u64,
        /// Sorted candidate qualified issue identifiers.
        matches: Vec<String>,
    },
    /// Unqualified numeric selector cannot be resolved without an execution repository.
    UnresolvedIssueSelector {
        /// The raw selector provided by the caller.
        raw: String,
        /// The parsed issue number.
        issue_num: u64,
    },
    /// Explicit `--repo` conflicts with `dag.source.repository`.
    ExecutionScopeMismatch {
        /// Repository passed explicitly via `--repo`.
        explicit_repo: String,
        /// Repository declared by the DAG source metadata.
        dag_source_repo: String,
    },
    /// Multi-repository DAG does not declare an execution repository.
    AmbiguousExecutionScope {
        /// Sorted repositories observed in DAG nodes.
        repositories: Vec<String>,
    },
    /// Malformed JSON or NDJSON payload.
    InvalidJson {
        /// Human-readable parse failure detail.
        detail: String,
    },
    /// Invalid Taskalisk `dag.json` document structure.
    InvalidDag {
        /// Structural validation detail.
        detail: String,
    },
    /// Invalid wire payload schema.
    InvalidPayload {
        /// Validation failure detail.
        detail: String,
    },
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConcertId { value } => write!(
                f,
                "invalid concert id: {value} (expected [A-Za-z0-9][A-Za-z0-9._-]{{0,63}})"
            ),
            Self::InvalidTrainSlug { value } => write!(
                f,
                "invalid train slug: {value} (expected [A-Za-z0-9][A-Za-z0-9._-]{{0,31}})"
            ),
            Self::InvalidRepoSlug { value } => {
                write!(f, "invalid repository: {value} (expected owner/repo)")
            }
            Self::InvalidIssueId { value } => write!(
                f,
                "invalid issue identifier: {value} (expected <number> or owner/repo#<number>)"
            ),
            Self::InvalidDiscoveryKind { value } => write!(
                f,
                "invalid kind: {value} (expected failed|missing-edge|new-task|blocked)"
            ),
            Self::InvalidOid { value } => write!(
                f,
                "invalid git object id: {value} (expected 40 or 64 hex characters)"
            ),
            Self::InvalidRefSlug { value } => {
                write!(f, "invalid encoded ref segment: {value}")
            }
            Self::InvalidSemaphoreCapacity { value } => write!(
                f,
                "invalid --sem-capacity: {value} (expected <name>=<positive-int>)"
            ),
            Self::InvalidMaxInFlightTrains { value } => write!(
                f,
                "invalid --max-in-flight-trains: {value} (expected positive integer >= 1)"
            ),
            Self::InvalidTrainLimit { flag, value } => {
                write!(f, "invalid {flag}: {value} (expected positive integer)")
            }
            Self::InvalidReviewPolicy { detail } => {
                write!(f, "invalid review policy: {detail}")
            }
            Self::AmbiguousIssueSelector {
                raw,
                issue_num,
                matches,
            } => write!(
                f,
                "ambiguous numeric issue selector '{raw}' matches multiple qualified issues ({}); pass a qualified --issue owner/repo#{issue_num}",
                matches.join(", ")
            ),
            Self::UnresolvedIssueSelector { raw, issue_num } => write!(
                f,
                "cannot resolve unqualified issue selector '{raw}' without a unique match or execution_repo; pass owner/repo#{issue_num}"
            ),
            Self::ExecutionScopeMismatch {
                explicit_repo,
                dag_source_repo,
            } => write!(
                f,
                "execution scope mismatch: --repo '{explicit_repo}' conflicts with dag.source.repository '{dag_source_repo}'"
            ),
            Self::AmbiguousExecutionScope { repositories } => write!(
                f,
                "ambiguous execution scope: DAG contains issues from multiple repositories ({}) with no source.repository; pass --repo <owner/repo> or set dag.source.repository",
                repositories.join(", ")
            ),
            Self::InvalidJson { detail } => write!(f, "failed to parse json: {detail}"),
            Self::InvalidDag { detail } => write!(f, "invalid Taskalisk dag.json: {detail}"),
            Self::InvalidPayload { detail } => write!(f, "invalid payload: {detail}"),
        }
    }
}

impl std::error::Error for UsageError {}

/// Which configured train boarding limit was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TrainLimitKind {
    /// Maximum number of boarded issues on the active train (`max_issues`).
    Issues,
    /// Maximum cumulative changed files relative to `active_train.base_ref` (`max_files`).
    Files,
    /// Maximum cumulative changed lines relative to `active_train.base_ref` (`max_lines`).
    Lines,
}

impl TrainLimitKind {
    /// Returns the canonical limit field/threshold name.
    pub const fn threshold_name(self) -> &'static str {
        match self {
            Self::Issues => "train_max_issues",
            Self::Files => "train_max_files",
            Self::Lines => "train_max_lines",
        }
    }
}

/// Details of a `mark-landed` review gate refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewGateFailure {
    /// Concert identifier.
    pub concert_id: String,
    /// Train slug.
    pub slug: String,
    /// Train branch name.
    pub train_branch: String,
    /// Resolved train tip commit OID, if the branch exists.
    pub tip_sha: Option<String>,
    /// Human-readable per-reviewer failure reasons.
    pub failures: Vec<String>,
}

/// Domain state-machine or admission invariant refusal (exit 1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DomainError {
    /// Attempted to change a concert's `execution_repo` during `refresh-dag`.
    ExecutionRepoChanged {
        /// Repository declared by the new DAG.
        incoming_repo: String,
        /// Repository already locked to the concert.
        existing_repo: String,
    },
    /// Taskalisk plan admission stream failed verification.
    InvalidPlanAdmission {
        /// Specific verification failure reason.
        reason: String,
    },
    /// Concert DAG lacks required Taskalisk plan admission metadata.
    AdmissionIncomplete {
        /// Concert identifier.
        concert_id: String,
        /// Actionable explanation of what is missing.
        reason: String,
    },
    /// No claimable tasks are currently eligible on the frontier.
    NoClaimableTasks {
        /// Concert identifier.
        concert_id: String,
        /// Ready tasks withheld by holds, meters, or dispatch holds.
        withheld_summary: Option<String>,
    },
    /// Issue is claimed by a different concert than requested.
    ClaimConcertMismatch {
        /// Canonical issue identifier.
        issue: String,
        /// Concert that owns the claim.
        claim_concert: String,
        /// Concert requested by the caller.
        requested_concert: String,
    },
    /// Boarding refused because the issue carries an active ejection hold.
    EjectionHoldActive {
        /// Canonical issue identifier.
        issue: String,
        /// Recorded hold reason.
        reason: String,
    },
    /// Boarding or reconciliation refused because prerequisites are unsatisfied or held.
    PrerequisitesUnsatisfied {
        /// Canonical issue identifier.
        issue: String,
        /// Unsatisfied or held prerequisite identifiers.
        unsatisfied: Vec<String>,
    },
    /// Issue is not currently parked in the concert.
    IssueNotParked {
        /// Concert identifier.
        concert_id: String,
        /// Canonical issue identifier.
        issue: String,
    },
    /// Issue does not carry an active ejection hold.
    NoActiveEjectionHold {
        /// Concert identifier.
        concert_id: String,
        /// Canonical issue identifier.
        issue: String,
    },
    /// Train slug already exists in the concert.
    TrainSlugAlreadyExists {
        /// Concert identifier.
        concert_id: String,
        /// Duplicate train slug.
        slug: String,
    },
    /// Active train cannot depart because it has zero boarded issues.
    TrainEmpty {
        /// Concert identifier.
        concert_id: String,
        /// Active train slug that has no boarded issues.
        slug: String,
    },
    /// Active train cannot depart because one or more boarded issues carry active ejection holds.
    TrainHasEjectionHolds {
        /// Concert identifier.
        concert_id: String,
        /// Active train slug that carries held boarded issues.
        slug: String,
        /// Sorted canonical identifiers of held boarded issues on the departing train.
        held_issues: Vec<String>,
    },
    /// Active train cannot depart because unlanded in-flight trains reached the configured cap.
    MaxInFlightTrainsReached {
        /// Concert identifier.
        concert_id: String,
        /// Configured `train_limits.max_in_flight_trains` backpressure limit.
        max_in_flight_trains: u64,
        /// Slugs of currently unlanded in-flight trains blocking departure.
        in_flight_trains: Vec<String>,
    },
    /// Train slug is already marked landed.
    TrainAlreadyLanded {
        /// Concert identifier.
        concert_id: String,
        /// Train slug.
        slug: String,
    },
    /// Train slug does not exist in the concert.
    TrainNotFound {
        /// Concert identifier.
        concert_id: String,
        /// Missing train slug.
        slug: String,
    },
    /// Ejection validation failed against the train's boarding records.
    EjectValidationFailed {
        /// Detailed explanation of the mismatch or ambiguity.
        detail: String,
    },
    /// Discovery ticket identifier was not found.
    DiscoveryNotFound {
        /// Concert identifier.
        concert_id: String,
        /// Ticket identifier (e.g. `D-001`).
        ticket_id: String,
    },
    /// Duplicate boarded merge SHA supplied to `init --boarded`.
    DuplicateBoardedMergeSha {
        /// Duplicate commit OID.
        merge_sha: String,
    },
    /// Boarding refused because the active train would exceed a configured size cap.
    TrainLimitExceeded {
        /// Concert identifier.
        concert_id: String,
        /// Active train slug.
        train_slug: String,
        /// Active train branch name.
        train_branch: String,
        /// Canonical issue identifier whose boarding was refused.
        issue: String,
        /// Which cap was exceeded (`issues`, `files`, or `lines`).
        kind: TrainLimitKind,
        /// Measured value (currently boarded issues, or projected cumulative files/lines).
        measured: u64,
        /// Configured hard limit that was exceeded.
        limit: u64,
        /// `true` when the active train currently has zero boarded issues (meaning a single task
        /// alone exceeds the cap and `flip-train` cannot resolve it).
        train_is_empty: bool,
    },
    /// Invalid review verdict supplied to `record-review`.
    InvalidReviewVerdict {
        /// The rejected verdict string.
        value: String,
    },
    /// Provided `--sha` does not match the live HEAD of the target train branch.
    ReviewShaMismatch {
        /// Target train slug.
        train_slug: String,
        /// Resolved full OID supplied by `--sha`.
        provided_sha: String,
        /// Live commit OID at `refs/heads/<train_branch>`.
        train_head_sha: String,
    },
    /// Marking a train landed was refused because one or more non-ejected boarded commits
    /// (or an adopted train branch tip) are not ancestors of the target base ref.
    TrainCommitsNotLanded {
        /// Concert identifier.
        concert_id: String,
        /// Train slug.
        slug: String,
        /// Target base ref checked (e.g. `main` or `origin/main`).
        base_ref: String,
        /// Human-readable list of every unreached issue and commit SHA / ref.
        unreached: Vec<String>,
    },
    /// Boarding refused because one or more direct or transitive prerequisites are already
    /// boarded on `active_train` (anti-chain wave-boundary invariant).
    WaveBoundary {
        /// Active train branch name (e.g. `train/sym1/a`).
        active_train: String,
        /// Sorted canonical IDs of blocking prerequisites currently boarded on `active_train`.
        blocking_boarded_issues: Vec<String>,
    },
    /// Marking a train landed was refused because the train tip lacks a current `READY`
    /// review attestation for one or more required reviewers.
    ReviewGateFailed(Box<ReviewGateFailure>),
    /// Task branch tip moved or verification context changed between pre-boarding
    /// `verify_cmd` execution and the locked merge step.
    VerifyTipMismatch {
        /// Canonical issue identifier.
        issue: String,
        /// Worker branch name.
        branch: String,
        /// Actionable mismatch description including verified vs current tip SHAs.
        detail: String,
    },
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExecutionRepoChanged {
                incoming_repo,
                existing_repo,
            } => write!(
                f,
                "refresh-dag refused: DAG execution repository '{incoming_repo}' does not match concert execution repository '{existing_repo}'"
            ),
            Self::InvalidPlanAdmission { reason } => {
                write!(f, "invalid Taskalisk plan admission evidence: {reason}")
            }
            Self::AdmissionIncomplete { concert_id, reason } => {
                write!(f, "claim-next refused for concert '{concert_id}': {reason}")
            }
            Self::NoClaimableTasks {
                concert_id,
                withheld_summary: Some(summary),
            } => write!(
                f,
                "no claimable tasks on frontier for concert '{concert_id}'; withheld ready tasks: {summary}"
            ),
            Self::NoClaimableTasks {
                concert_id,
                withheld_summary: None,
            } => {
                write!(
                    f,
                    "no claimable tasks on frontier for concert '{concert_id}'"
                )
            }
            Self::ClaimConcertMismatch {
                issue,
                claim_concert,
                requested_concert,
            } => write!(
                f,
                "issue '{issue}' is claimed by concert '{claim_concert}', not '{requested_concert}'"
            ),
            Self::EjectionHoldActive { issue, reason } => {
                write!(
                    f,
                    "refusing to board {issue}: active ejection hold ({reason})"
                )
            }
            Self::PrerequisitesUnsatisfied { issue, unsatisfied } => write!(
                f,
                "refusing operation for {issue}: unsatisfied or held prerequisite(s): {}",
                unsatisfied.join(", ")
            ),
            Self::IssueNotParked { concert_id, issue } => {
                write!(
                    f,
                    "unpark: issue '{issue}' is not parked in concert '{concert_id}'"
                )
            }
            Self::NoActiveEjectionHold { concert_id, issue } => write!(
                f,
                "reconcile: issue '{issue}' does not have an active ejection hold in concert '{concert_id}'"
            ),
            Self::TrainSlugAlreadyExists { concert_id, slug } => write!(
                f,
                "flip-train: train slug '{slug}' already exists in concert '{concert_id}'"
            ),
            Self::TrainEmpty { concert_id, slug } => write!(
                f,
                "flip-train: refusing to depart empty train '{slug}' in concert '{concert_id}' (board at least one issue first)"
            ),
            Self::TrainHasEjectionHolds {
                concert_id,
                slug,
                held_issues,
            } => write!(
                f,
                "flip-train: refusing to depart train '{slug}' in concert '{concert_id}': active ejection hold(s) on boarded issue(s): {} (reconcile or eject held issue(s) first)",
                held_issues.join(", ")
            ),
            Self::TrainAlreadyLanded { concert_id, slug } => write!(
                f,
                "mark-landed: train '{slug}' is already marked landed in concert '{concert_id}'"
            ),
            Self::TrainNotFound { concert_id, slug } => {
                write!(f, "train '{slug}' not found in concert '{concert_id}'")
            }
            Self::EjectValidationFailed { detail } => write!(f, "eject: {detail}"),
            Self::DiscoveryNotFound { .. }
            | Self::DuplicateBoardedMergeSha { .. }
            | Self::TrainLimitExceeded { .. }
            | Self::InvalidReviewVerdict { .. }
            | Self::ReviewShaMismatch { .. }
            | Self::TrainCommitsNotLanded { .. }
            | Self::WaveBoundary { .. }
            | Self::ReviewGateFailed(_)
            | Self::MaxInFlightTrainsReached { .. }
            | Self::VerifyTipMismatch { .. } => self.fmt_train_and_review(f),
        }
    }
}

impl DomainError {
    fn fmt_train_and_review(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DiscoveryNotFound {
                concert_id,
                ticket_id,
            } => write!(
                f,
                "discovery-resolve: ticket '{ticket_id}' not found in concert '{concert_id}'"
            ),
            Self::DuplicateBoardedMergeSha { merge_sha } => write!(
                f,
                "init: duplicate --boarded merge SHA '{}' across multiple issues",
                short_sha(merge_sha)
            ),
            Self::MaxInFlightTrainsReached {
                concert_id,
                max_in_flight_trains,
                in_flight_trains,
            } => write!(
                f,
                "flip-train: refusing to depart in concert '{concert_id}': {} in-flight train(s) reached max_in_flight_trains ({max_in_flight_trains}); unlanded train(s): {} (run 'git symphony mark-landed' first)",
                in_flight_trains.len(),
                in_flight_trains.join(", ")
            ),
            Self::TrainLimitExceeded { .. } => fmt_train_limit_exceeded(self, f),
            Self::InvalidReviewVerdict { value } => write!(
                f,
                "invalid review verdict '{value}' (expected READY|CHANGES_REQUIRED|INVESTIGATION_REQUIRED|BLOCKED)"
            ),
            Self::ReviewShaMismatch {
                train_slug,
                provided_sha,
                train_head_sha,
            } => write!(
                f,
                "record-review: --sha {} does not match current HEAD {} of train '{train_slug}'",
                short_sha(provided_sha),
                short_sha(train_head_sha)
            ),
            Self::TrainCommitsNotLanded {
                concert_id,
                slug,
                base_ref,
                unreached,
            } => write!(
                f,
                "mark-landed: train '{slug}' in concert '{concert_id}' has commit(s) not reachable from '{base_ref}': {}",
                unreached.join("; ")
            ),
            Self::WaveBoundary {
                active_train,
                blocking_boarded_issues,
            } => write!(
                f,
                "refusing to board onto {active_train} (wave_boundary): prerequisite(s) already boarded on active train: {}",
                blocking_boarded_issues.join(", ")
            ),
            Self::ReviewGateFailed(failure) => fmt_review_gate_failed(failure, f),
            Self::VerifyTipMismatch {
                issue,
                branch,
                detail,
            } => write!(
                f,
                "merge-to-train: refusing to board {issue} ({branch}): {detail}"
            ),
            _ => Ok(()),
        }
    }
}

fn fmt_train_limit_exceeded(err: &DomainError, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let DomainError::TrainLimitExceeded {
        concert_id,
        train_branch,
        issue,
        kind,
        measured,
        limit,
        train_is_empty,
        ..
    } = err
    else {
        return Ok(());
    };
    let threshold = kind.threshold_name();
    match (kind, train_is_empty) {
        (TrainLimitKind::Issues, _) => write!(
            f,
            "refusing to board {issue} onto {train_branch}: train issue cap reached ({measured}/{limit} issues already boarded; {threshold}={limit}); run 'git symphony flip-train --concert {concert_id}'"
        ),
        (TrainLimitKind::Files, true) => write!(
            f,
            "refusing to board {issue} onto {train_branch}: single task alone exceeds {threshold}={limit} on empty train ({measured} changed files); split or reduce the task, raise the cap, or park it for the Dispatcher"
        ),
        (TrainLimitKind::Files, false) => write!(
            f,
            "refusing to board {issue} onto {train_branch}: train file cap exceeded ({measured} changed files exceeds {threshold}={limit}); run 'git symphony flip-train --concert {concert_id}'"
        ),
        (TrainLimitKind::Lines, true) => write!(
            f,
            "refusing to board {issue} onto {train_branch}: single task alone exceeds {threshold}={limit} on empty train ({measured} changed lines); split or reduce the task, raise the cap, or park it for the Dispatcher"
        ),
        (TrainLimitKind::Lines, false) => write!(
            f,
            "refusing to board {issue} onto {train_branch}: train line cap exceeded ({measured} changed lines exceeds {threshold}={limit}); run 'git symphony flip-train --concert {concert_id}'"
        ),
    }
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(10).collect()
}

fn fmt_review_gate_failed(failure: &ReviewGateFailure, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let ReviewGateFailure {
        concert_id,
        slug,
        train_branch,
        tip_sha,
        failures,
    } = failure;
    let recovery = match tip_sha {
        Some(sha) => format!(
            "record a current READY attestation with: git symphony record-review --concert {concert_id} --train {slug} --reviewer <reviewer> --verdict READY --sha {sha}"
        ),
        None => format!(
            "restore train branch '{train_branch}' and record a READY review attestation before running mark-landed"
        ),
    };
    write!(
        f,
        "mark-landed: train '{slug}' ({train_branch}) in concert '{concert_id}' failed review gate: {}; {recovery}",
        failures.join("; ")
    )
}
impl std::error::Error for DomainError {}

/// Unified error returned by `symphony-core` operations with explicit exit-code mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    /// Domain/operational failure (exit 1).
    Domain(DomainError),
    /// Usage/input validation failure (exit 2).
    Usage(UsageError),
}

impl CoreError {
    /// Returns the mapped CLI exit code (`1` for domain errors, `2` for usage errors).
    pub const fn exit_code(&self) -> ExitCode {
        match self {
            Self::Domain(_) => ExitCode::Domain,
            Self::Usage(_) => ExitCode::Usage,
        }
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Domain(err) => err.fmt(f),
            Self::Usage(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for CoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Domain(err) => Some(err),
            Self::Usage(err) => Some(err),
        }
    }
}

impl From<DomainError> for CoreError {
    fn from(value: DomainError) -> Self {
        Self::Domain(value)
    }
}

impl From<UsageError> for CoreError {
    fn from(value: UsageError) -> Self {
        Self::Usage(value)
    }
}

/// Errors produced by external HEXAGON port adapters (`GitPort`, `LockPort`, `ClockPort`,
/// `TaskaliskPort`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PortError {
    /// Atomic compare-and-swap ref update failed because the ref moved concurrently.
    CasConflict {
        /// Reference name whose CAS failed.
        ref_name: String,
        /// Expected object ID before update.
        expected_oid: String,
    },
    /// Requested Git ref, branch, remote, or artifact was not found.
    NotFound {
        /// Description of the missing resource.
        resource: String,
    },
    /// Required external binary (`git`, `git-locks`, `taskalisk`) is unavailable (exit 2).
    MissingDependency {
        /// Name of the missing binary.
        binary: String,
        /// Actionable installation guidance.
        hint: String,
    },
    /// Git merge conflicted and was cleanly aborted.
    MergeConflict {
        /// Source branch being merged.
        source_branch: String,
        /// Target train branch.
        target_branch: String,
    },
    /// Git revert conflicted and was cleanly aborted.
    RevertConflict {
        /// Merge commit SHA whose revert conflicted.
        merge_sha: String,
        /// Train branch being reverted.
        train_branch: String,
    },
    /// External command exited with non-zero status.
    CommandFailed {
        /// Program name invoked.
        program: String,
        /// Process exit code when available.
        status: Option<i32>,
        /// Captured stderr detail.
        stderr: String,
    },
    /// External command emitted malformed or unexpected output.
    InvalidOutput {
        /// Program or subsystem that emitted the output.
        source_name: String,
        /// Validation detail.
        detail: String,
    },
    /// Generic adapter I/O failure.
    Io {
        /// Operation description.
        operation: String,
        /// Error detail string.
        detail: String,
    },
}

impl PortError {
    /// Maps a port error to the appropriate CLI exit code.
    pub const fn exit_code(&self) -> ExitCode {
        match self {
            Self::MissingDependency { .. } => ExitCode::Usage,
            Self::CasConflict { .. }
            | Self::NotFound { .. }
            | Self::MergeConflict { .. }
            | Self::RevertConflict { .. }
            | Self::CommandFailed { .. }
            | Self::InvalidOutput { .. }
            | Self::Io { .. } => ExitCode::Domain,
        }
    }
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CasConflict {
                ref_name,
                expected_oid,
            } => {
                write!(
                    f,
                    "atomic CAS update failed for {ref_name} (expected {expected_oid})"
                )
            }
            Self::NotFound { resource } => write!(f, "not found: {resource}"),
            Self::MissingDependency { binary, hint } => {
                write!(f, "missing required dependency: {binary} ({hint})")
            }
            Self::MergeConflict {
                source_branch,
                target_branch,
            } => {
                write!(
                    f,
                    "merge conflict boarding {source_branch} onto {target_branch}"
                )
            }
            Self::RevertConflict {
                merge_sha,
                train_branch,
            } => {
                write!(f, "revert of {merge_sha} conflicted on {train_branch}")
            }
            Self::CommandFailed {
                program,
                status,
                stderr,
            } => match status {
                Some(code) => write!(f, "{program} exited with status {code}: {stderr}"),
                None => write!(f, "{program} terminated unexpectedly: {stderr}"),
            },
            Self::InvalidOutput {
                source_name,
                detail,
            } => {
                write!(f, "invalid output from {source_name}: {detail}")
            }
            Self::Io { operation, detail } => write!(f, "i/o error during {operation}: {detail}"),
        }
    }
}

impl std::error::Error for PortError {}
