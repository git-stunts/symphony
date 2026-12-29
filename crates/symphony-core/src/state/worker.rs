//! Pure worker state transitions: `claim-next`, `merge-to-train`, `park`, `unpark`, and `reclaim`.

use std::collections::BTreeSet;

use crate::error::{CoreError, DomainError};
use crate::graph::{
    FrontierContext, FrontierEntry, check_prereqs_satisfied, compute_frontier_details,
    find_wave_boundary_blockers,
};
use crate::metadata::SCHEMA_VERSION;
use crate::model::identifiers::normalize_issue_key;
use crate::model::{
    ClaimPayload, ConcertId, ConcertState, DagContainer, DiscoveriesContainer, DiscoveryKind,
    DiscoveryStatus, DiscoveryTicket, EjectionHoldStatus, IssueId, Oid, ParkedTask,
    TrainIssueRecord,
};
use crate::state::train_limits::{train_caps_reached, validate_train_limits};

/// Input for planning the next claim (`claim-next`).
#[derive(Debug, Clone)]
pub struct ClaimNextInput {
    /// Worker holder identifier.
    pub holder: String,
    /// Normalized issue IDs to skip (e.g. concurrently claimed during CAS retries).
    pub skip_normalized: BTreeSet<String>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`plan_claim_next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimTransition {
    /// Selected eligible frontier candidate.
    pub selected: FrontierEntry,
    /// Claim payload to write atomically at `claim.claim_ref`.
    pub claim: ClaimPayload,
    /// Updated concert state with incremented epoch.
    pub state: ConcertState,
}

/// Input for boarding a claimed issue onto the active train (`merge-to-train`).
#[derive(Debug, Clone)]
pub struct MergeToTrainInput {
    /// Canonical issue being boarded.
    pub issue: IssueId,
    /// Worker branch merged onto the active train.
    pub branch: String,
    /// Verified two-parent merge commit OID produced on the active train.
    pub merge_sha: Oid,
    /// Active claim payload being released on boarding.
    pub claim: ClaimPayload,
    /// Maximum number of boarded issues before flagging `train_ready_to_depart`.
    pub train_max: usize,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Evidence that a concert's configured `verify_cmd` succeeded against a clean task worktree
/// at an exact branch tip OID before acquiring `git-locks` for `merge-to-train`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTipEvidence {
    /// Canonical issue verified.
    pub issue: IssueId,
    /// Task branch verified.
    pub branch: String,
    /// Exact full commit OID verified against `verify_cmd`.
    pub tip_sha: Oid,
    /// Exact `verify_cmd` string executed.
    pub verify_cmd: String,
}

/// Output of [`apply_merge_to_train`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeToTrainTransition {
    /// Updated concert state with the issue recorded as merged and epoch incremented.
    pub state: ConcertState,
    /// Newly eligible frontier entries unlocked by boarding this issue and releasing its resources.
    pub newly_unlocked: Vec<FrontierEntry>,
    /// Number of eligible tasks remaining on the frontier.
    pub frontier_remaining: usize,
    /// Number of ready tasks still withheld after boarding.
    pub withheld_count: usize,
    /// Total number of issues boarded on the active train.
    pub train_issue_count: usize,
    /// Whether the active train has reached `train_max` or drained the concert's frontier/claims.
    pub train_ready_to_depart: bool,
}

/// Input for parking a task (`park`).
#[derive(Debug, Clone)]
pub struct ParkInput {
    /// Canonical issue being parked.
    pub issue: IssueId,
    /// Discovery ticket kind (`failed`, `missing-edge`, `new-task`, `blocked`).
    pub kind: DiscoveryKind,
    /// Reason the task is being parked.
    pub reason: String,
    /// Optional truncated evidence text.
    pub evidence: Option<String>,
    /// Optional active claim held for this issue in the same concert.
    pub active_claim: Option<ClaimPayload>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_park`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkTransition {
    /// Updated concert state with `parked_tasks` entry and epoch incremented.
    pub state: ConcertState,
    /// Updated discoveries container with new ticket appended.
    pub discoveries: DiscoveriesContainer,
    /// Newly created discovery ticket.
    pub ticket: DiscoveryTicket,
}

/// Input for unparking a task (`unpark`).
#[derive(Debug, Clone)]
pub struct UnparkInput {
    /// Canonical issue to unpark.
    pub issue: IssueId,
    /// Optional operator reason.
    pub reason: Option<String>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_unpark`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnparkTransition {
    /// Updated concert state with the task removed from `parked_tasks` and epoch incremented.
    pub state: ConcertState,
}

/// Input for reclaiming an active claim (`reclaim`).
#[derive(Debug, Clone)]
pub struct ReclaimInput {
    /// Active claim payload being reclaimed.
    pub claim: ClaimPayload,
    /// Optional operator reason.
    pub reason: Option<String>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_reclaim`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimTransition {
    /// Updated concert state with any `claimed` ejection hold cleared and epoch incremented.
    pub state: ConcertState,
}

/// Selects the highest-ranked eligible task on the rolling frontier and constructs its claim
/// payload + next concert state.
///
/// Fails closed if `dag_container` lacks complete Taskalisk admission metadata (`complete != true`).
///
/// # Errors
///
/// - Returns [`DomainError::AdmissionIncomplete`] when admission metadata is missing or incomplete.
/// - Returns [`DomainError::NoClaimableTasks`] when no eligible frontier task exists (including
///   actionable reasons for withheld ready tasks).
/// - Returns [`CoreError::Usage`] if the selected DAG node ID is not a valid qualified [`IssueId`].
pub fn plan_claim_next(
    dag_container: &DagContainer,
    state: &ConcertState,
    all_claims: &[ClaimPayload],
    other_concerts_merged: &[String],
    input: &ClaimNextInput,
) -> Result<ClaimTransition, CoreError> {
    if !dag_container.is_admission_complete() {
        let reason = dag_container
            .admission
            .as_ref()
            .and_then(|a| a.reason.clone())
            .unwrap_or_else(|| "missing Taskalisk plan admission metadata".to_owned());
        return Err(DomainError::AdmissionIncomplete {
            concert_id: state.concert_id.as_str().to_owned(),
            reason,
        }
        .into());
    }

    let details = compute_frontier_details(
        dag_container,
        &FrontierContext::from_state(state),
        all_claims,
        other_concerts_merged,
    );

    let candidate = details
        .eligible
        .iter()
        .find(|entry| {
            !input
                .skip_normalized
                .contains(&normalize_issue_key(&entry.id))
        })
        .cloned();

    let Some(selected) = candidate else {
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
            concert_id: state.concert_id.as_str().to_owned(),
            withheld_summary,
        }
        .into());
    };

    build_claim_transition(state, selected, &input.holder, &input.now)
}

/// Builds a [`ClaimTransition`] for an already-selected eligible [`FrontierEntry`].
///
/// # Errors
///
/// Returns [`CoreError::Usage`] if `selected.id` is not a valid qualified [`IssueId`].
pub fn build_claim_transition(
    state: &ConcertState,
    selected: FrontierEntry,
    holder: &str,
    now: &str,
) -> Result<ClaimTransition, CoreError> {
    let issue_id = IssueId::parse(&selected.id)?;
    let claim_ref = issue_id.claim_ref();
    let branch = issue_id.branch_name(&state.concert_id);
    let worktree = issue_id.worktree_path(&state.worktrees_dir, &state.concert_id);

    let claim = ClaimPayload {
        schema_version: SCHEMA_VERSION,
        issue: selected.id.clone(),
        issue_num: selected.issue_num,
        title: selected.title.clone(),
        concert_id: state.concert_id.as_str().to_owned(),
        holder: holder.to_owned(),
        claim_ref: Some(claim_ref),
        branch,
        worktree,
        holds: selected.holds.clone(),
        meters: selected.meters.clone(),
        claimed_at: now.to_owned(),
        base_train: state.active_train.branch.clone(),
    };

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    now.clone_into(&mut next_state.updated_at);

    Ok(ClaimTransition {
        selected,
        claim,
        state: next_state,
    })
}

/// Validates under lock that the current task branch tip still matches the pre-boarding
/// `verify_cmd` evidence when the concert configures `state.verify_cmd`.
///
/// # Errors
///
/// Returns [`DomainError::VerifyTipMismatch`] if `state.verify_cmd` is configured and either
/// verification evidence is missing, the command/issue/branch changed, or `current_tip_sha`
/// differs from the verified tip SHA.
pub fn validate_verified_tip(
    state: &ConcertState,
    issue: &IssueId,
    branch: &str,
    current_tip_sha: &Oid,
    evidence: Option<&VerifiedTipEvidence>,
) -> Result<(), DomainError> {
    let Some(expected_cmd) = state.verify_cmd.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Ok(());
    };
    let Some(ev) = evidence else {
        return Err(DomainError::VerifyTipMismatch {
            issue: issue.as_str().to_owned(),
            branch: branch.to_owned(),
            detail: String::from(
                "pre-boarding verify_cmd was not executed before acquiring merge lock",
            ),
        });
    };
    if ev.verify_cmd != expected_cmd || ev.issue != *issue || ev.branch != branch {
        return Err(DomainError::VerifyTipMismatch {
            issue: issue.as_str().to_owned(),
            branch: branch.to_owned(),
            detail: String::from(
                "pre-boarding verification target no longer matches locked concert state",
            ),
        });
    }
    if ev.tip_sha != *current_tip_sha {
        return Err(DomainError::VerifyTipMismatch {
            issue: issue.as_str().to_owned(),
            branch: branch.to_owned(),
            detail: format!(
                "task branch tip moved after verify_cmd (verified {}, current {})",
                ev.tip_sha.as_str(),
                current_tip_sha.as_str()
            ),
        });
    }
    Ok(())
}

/// Validates domain preconditions before mutating the active train during `merge-to-train`:
///
/// 1. The claim belongs to `target_concert`.
/// 2. The issue carries no active ejection hold (matched case-insensitively).
/// 3. All direct and transitive prerequisites are satisfied and hold-free.
/// 4. No direct or transitive prerequisite is currently boarded on `state.active_train`
///    (anti-chain wave-boundary invariant).
///
/// # Errors
///
/// Returns [`DomainError::ClaimConcertMismatch`], [`DomainError::EjectionHoldActive`],
/// [`DomainError::PrerequisitesUnsatisfied`], or [`DomainError::WaveBoundary`].
pub fn validate_board_preconditions(
    dag_container: &DagContainer,
    state: &ConcertState,
    claim: &ClaimPayload,
    target_concert: &ConcertId,
    canonical_issue: &IssueId,
) -> Result<(), DomainError> {
    if claim.concert_id != target_concert.as_str() {
        return Err(DomainError::ClaimConcertMismatch {
            issue: canonical_issue.as_str().to_owned(),
            claim_concert: claim.concert_id.clone(),
            requested_concert: target_concert.as_str().to_owned(),
        });
    }

    let target_norm = canonical_issue.normalized();
    if let Some((_, hold)) = state
        .ejection_holds
        .iter()
        .find(|(k, _)| normalize_issue_key(k) == target_norm)
    {
        return Err(DomainError::EjectionHoldActive {
            issue: canonical_issue.as_str().to_owned(),
            reason: hold.reason.clone(),
        });
    }

    let prereq = check_prereqs_satisfied(
        dag_container,
        &FrontierContext::from_state(state),
        canonical_issue.as_str(),
    );
    if !prereq.ok {
        return Err(DomainError::PrerequisitesUnsatisfied {
            issue: canonical_issue.as_str().to_owned(),
            unsatisfied: prereq.unsatisfied,
        });
    }

    let active_slug = state.active_train.slug.as_str();
    let active_issues = state
        .train_issues
        .get(active_slug)
        .map_or(&[][..], Vec::as_slice);
    let blocking_boarded_issues =
        find_wave_boundary_blockers(dag_container, active_issues, canonical_issue.as_str());
    if !blocking_boarded_issues.is_empty() {
        return Err(DomainError::WaveBoundary {
            active_train: state.active_train.branch.clone(),
            blocking_boarded_issues,
        });
    }

    Ok(())
}

/// Applies a pure `merge-to-train` transition after the merge commit has been verified.
///
/// # Errors
///
/// Returns [`CoreError::Domain`] if any boarding precondition fails.
pub fn apply_merge_to_train(
    dag_container: &DagContainer,
    state: &ConcertState,
    all_claims_before: &[ClaimPayload],
    other_concerts_merged: &[String],
    input: &MergeToTrainInput,
) -> Result<MergeToTrainTransition, CoreError> {
    validate_board_preconditions(
        dag_container,
        state,
        &input.claim,
        &state.concert_id,
        &input.issue,
    )?;

    let override_max = u64::try_from(input.train_max).unwrap_or(u64::MAX);
    let effective_limits = state
        .effective_train_limits()
        .with_tightened_max_issues(Some(override_max))?;
    validate_train_limits(state, effective_limits, None, &input.issue)?;

    let before_details = compute_frontier_details(
        dag_container,
        &FrontierContext::from_state(state),
        all_claims_before,
        other_concerts_merged,
    );
    let before_ids: BTreeSet<String> = before_details
        .eligible
        .iter()
        .map(|e| e.id.clone())
        .collect();

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);

    let target_norm = input.issue.normalized();
    if !next_state
        .merged_tasks
        .iter()
        .any(|existing| normalize_issue_key(existing) == target_norm)
    {
        next_state
            .merged_tasks
            .push(input.issue.as_str().to_owned());
    }

    let slug_key = next_state.active_train.slug.as_str().to_owned();
    let train_entry = next_state.train_issues.entry(slug_key.clone()).or_default();
    train_entry.push(TrainIssueRecord {
        issue: input.issue.as_str().to_owned(),
        issue_num: input.issue.number(),
        branch: Some(input.branch.clone()),
        merge_sha: Some(input.merge_sha.as_str().to_owned()),
        adopted: None,
        merged_at: input.now.clone(),
    });
    let train_issue_count = train_entry.len();

    let after_claims: Vec<ClaimPayload> = all_claims_before
        .iter()
        .filter(|c| normalize_issue_key(&c.issue) != target_norm)
        .cloned()
        .collect();

    let after_details = compute_frontier_details(
        dag_container,
        &FrontierContext::from_state(&next_state),
        &after_claims,
        other_concerts_merged,
    );

    let newly_unlocked: Vec<FrontierEntry> = after_details
        .eligible
        .iter()
        .filter(|e| !before_ids.contains(&e.id))
        .cloned()
        .collect();

    let remaining_self_claims = after_claims
        .iter()
        .filter(|c| c.concert_id == next_state.concert_id.as_str())
        .count();

    let frontier_remaining = after_details.eligible.len();
    let withheld_count = after_details.withheld.len();
    let train_ready_to_depart = train_caps_reached(effective_limits, train_issue_count, None)
        || (frontier_remaining == 0 && remaining_self_claims == 0);

    Ok(MergeToTrainTransition {
        state: next_state,
        newly_unlocked,
        frontier_remaining,
        withheld_count,
        train_issue_count,
        train_ready_to_depart,
    })
}

/// Applies a pure `park` transition, creating a discovery ticket and clearing any `claimed`
/// ejection hold on the parked issue (while leaving `merged` holds intact).
///
/// # Errors
///
/// Returns [`DomainError::ClaimConcertMismatch`] if `input.active_claim` belongs to a different
/// concert.
pub fn apply_park(
    state: &ConcertState,
    discoveries: &DiscoveriesContainer,
    input: &ParkInput,
) -> Result<ParkTransition, DomainError> {
    let mut branch = None;
    let mut worktree = None;
    if let Some(claim) = &input.active_claim {
        if claim.concert_id != state.concert_id.as_str() {
            return Err(DomainError::ClaimConcertMismatch {
                issue: input.issue.as_str().to_owned(),
                claim_concert: claim.concert_id.clone(),
                requested_concert: state.concert_id.as_str().to_owned(),
            });
        }
        if !claim.branch.is_empty() {
            branch = Some(claim.branch.clone());
        }
        if !claim.worktree.is_empty() {
            worktree = Some(claim.worktree.clone());
        }
    }

    let ticket_id = discoveries.next_ticket_id();
    let ticket = DiscoveryTicket {
        id: ticket_id.clone(),
        issue: Some(input.issue.as_str().to_owned()),
        issue_num: Some(input.issue.number()),
        kind: input.kind,
        reason: input.reason.clone(),
        evidence: input.evidence.clone().filter(|s| !s.is_empty()),
        branch: branch.clone(),
        impacted_downstream: None,
        impacted_merged: None,
        impacted_claimed: None,
        impacted_foreign_claimed: None,
        status: DiscoveryStatus::Open,
        created_at: input.now.clone(),
        resolved_at: None,
        resolution: None,
    };

    let mut next_disc = discoveries.clone();
    next_disc.next_seq = next_disc.next_seq.saturating_add(1);
    next_disc.tickets.push(ticket.clone());

    let target_norm = input.issue.normalized();
    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);
    next_state.ejection_holds.retain(|k, hold| {
        !(normalize_issue_key(k) == target_norm && hold.status == EjectionHoldStatus::Claimed)
    });
    next_state.parked_tasks.insert(
        input.issue.as_str().to_owned(),
        ParkedTask {
            issue: input.issue.as_str().to_owned(),
            issue_num: input.issue.number(),
            kind: input.kind,
            reason: input.reason.clone(),
            branch,
            worktree,
            ticket_id,
            parked_at: input.now.clone(),
        },
    );

    Ok(ParkTransition {
        state: next_state,
        discoveries: next_disc,
        ticket,
    })
}

/// Applies a pure `unpark` transition, matching the parked issue key case-insensitively.
///
/// # Errors
///
/// Returns [`DomainError::IssueNotParked`] if the issue is not currently parked in `state`.
pub fn apply_unpark(
    state: &ConcertState,
    input: &UnparkInput,
) -> Result<UnparkTransition, DomainError> {
    let target_norm = input.issue.normalized();
    if !state
        .parked_tasks
        .keys()
        .any(|k| normalize_issue_key(k) == target_norm)
    {
        return Err(DomainError::IssueNotParked {
            concert_id: state.concert_id.as_str().to_owned(),
            issue: input.issue.as_str().to_owned(),
        });
    }

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);
    next_state
        .parked_tasks
        .retain(|k, _| normalize_issue_key(k) != target_norm);

    Ok(UnparkTransition { state: next_state })
}

/// Applies a pure `reclaim` transition, clearing any `claimed` ejection hold for the reclaimed
/// issue and bumping `state.epoch`.
///
/// # Errors
///
/// Returns [`DomainError::ClaimConcertMismatch`] if `input.claim` belongs to a different concert.
pub fn apply_reclaim(
    state: &ConcertState,
    input: &ReclaimInput,
) -> Result<ReclaimTransition, DomainError> {
    if input.claim.concert_id != state.concert_id.as_str() {
        return Err(DomainError::ClaimConcertMismatch {
            issue: input.claim.issue.clone(),
            claim_concert: input.claim.concert_id.clone(),
            requested_concert: state.concert_id.as_str().to_owned(),
        });
    }

    let target_norm = normalize_issue_key(&input.claim.issue);
    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);
    next_state.ejection_holds.retain(|k, hold| {
        !(normalize_issue_key(k) == target_norm && hold.status == EjectionHoldStatus::Claimed)
    });

    Ok(ReclaimTransition { state: next_state })
}
