//! Pure conductor state transitions: `flip-train`, `mark-landed`, `eject`, and `reconcile`.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{CoreError, DomainError, ReviewGateFailure, UsageError};
use crate::graph::{
    FrontierContext, FrontierEntry, check_prereqs_satisfied, compute_frontier_details,
    compute_impacted_downstream,
};
use crate::model::identifiers::normalize_issue_key;
use crate::model::{
    ClaimPayload, ConcertState, DagContainer, DiscoveriesContainer, DiscoveryKind, DiscoveryStatus,
    DiscoveryTicket, EjectedTaskRecord, EjectionHold, EjectionHoldStatus, IssueId, Oid, ParkedTask,
    ReconciledTaskRecord, ReviewVerdict, TrainInfo, TrainIssueRecord, TrainReviewRecord,
    TrainReviewStatus, TrainSlug,
};

/// Input for flipping the active train (`flip-train`).
#[derive(Debug, Clone)]
pub struct FlipTrainInput {
    /// Explicit next train slug (`None` derives via [`TrainSlug::next_slug`]).
    pub next_slug: Option<TrainSlug>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_flip_train`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlipTrainTransition {
    /// Previous active train moved into `in_flight_trains`.
    pub previous_train: TrainInfo,
    /// Newly created active train.
    pub new_active_train: TrainInfo,
    /// Updated concert state with incremented epoch.
    pub state: ConcertState,
}

/// Input for marking a train landed (`mark-landed`).
#[derive(Debug, Clone)]
pub struct MarkLandedInput {
    /// Normalized slug of the train that landed on the base branch.
    pub train_slug: TrainSlug,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_mark_landed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkLandedTransition {
    /// Updated concert state with the train recorded in `landed_trains` and epoch incremented.
    pub state: ConcertState,
}

/// Single boarded issue entry requiring commit-ancestry verification on `mark-landed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardedCommitCheck {
    /// Canonical issue identifier (e.g. `owner/repo#1`).
    pub issue: String,
    /// Recorded merge commit SHA on the train.
    pub merge_sha: String,
}

/// Pure plan of Git ancestry checks required before marking a train landed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkLandedAncestryPlan {
    /// Train slug being marked landed.
    pub train_slug: TrainSlug,
    /// Train branch name (`train/<cid>/<slug>` or adopted branch).
    pub train_branch: String,
    /// Non-ejected boarded entries with a recorded `merge_sha`.
    pub commit_checks: Vec<BoardedCommitCheck>,
    /// Legacy adopted entries without a recorded `merge_sha` (requiring train branch tip check).
    pub adopted_without_sha: Vec<String>,
}

/// Outcome of probing whether a commit or ref is an ancestor of the target base ref.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AncestryProbe {
    /// Candidate resolved to a commit and is an ancestor of the target base ref.
    Ancestor,
    /// Candidate resolved to a commit that is not an ancestor of the target base ref.
    NotAncestor {
        /// Resolved commit OID when available (used in diagnostics for branch refs).
        resolved_oid: Option<String>,
    },
    /// Candidate commit or ref does not exist in the Git object database.
    MissingCommit,
}

/// Input for ejecting a boarded issue from a train (`eject`).
#[derive(Debug, Clone)]
pub struct EjectInput {
    /// Train slug from which the issue was reverted.
    pub train_slug: TrainSlug,
    /// Canonical issue identifier being ejected.
    pub issue: IssueId,
    /// Verified full merge commit OID that was reverted.
    pub merge_sha: Oid,
    /// Verified full revert commit OID created on the train.
    pub revert_sha: Oid,
    /// Operator-supplied ejection reason.
    pub reason: String,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_eject`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EjectTransition {
    /// Updated concert state with `ejection_holds`, `parked_tasks`, `ejected_tasks`, and epoch.
    pub state: ConcertState,
    /// Updated discoveries queue with ejection ticket appended.
    pub discoveries: DiscoveriesContainer,
    /// Created discovery ticket.
    pub ticket: DiscoveryTicket,
    /// Train branch name from which the issue was ejected.
    pub train_branch: String,
    /// Impacted downstream tasks (merged + self-concert claimed).
    pub impacted_downstream: Vec<String>,
    /// Impacted downstream tasks currently merged on trains.
    pub impacted_merged: Vec<String>,
    /// Impacted downstream tasks claimed by this concert (recorded in `ejection_holds`).
    pub impacted_claimed: Vec<String>,
    /// Impacted downstream tasks claimed by foreign concerts (reported separately, NOT stored in
    /// local `ejection_holds`).
    pub impacted_foreign_claimed: Vec<String>,
}

/// Input for reconciling an ejection hold (`reconcile`).
#[derive(Debug, Clone)]
pub struct ReconcileInput {
    /// Canonical issue whose ejection hold is being cleared.
    pub issue: IssueId,
    /// Optional operator reconciliation note.
    pub reason: Option<String>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_reconcile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileTransition {
    /// Updated concert state with hold removed, audit record appended, and epoch incremented.
    pub state: ConcertState,
    /// Newly eligible frontier tasks unlocked by clearing this hold.
    pub newly_unlocked: Vec<FrontierEntry>,
    /// Number of eligible tasks remaining on the frontier.
    pub frontier_remaining: usize,
    /// Remaining active ejection hold keys.
    pub remaining_ejection_holds: Vec<String>,
}

/// Input for recording a commit-SHA-bound review attestation (`record-review`).
#[derive(Debug, Clone)]
pub struct RecordReviewInput {
    /// Target active or in-flight train slug.
    pub train_slug: TrainSlug,
    /// Reviewer identifier (e.g. `baker-street`).
    pub reviewer: String,
    /// Canonical Baker Street verdict.
    pub verdict: ReviewVerdict,
    /// Full resolved commit OID supplied by `--sha`.
    pub sha: Oid,
    /// Live resolved commit OID of `refs/heads/<train_branch>`.
    pub train_head_sha: Oid,
    /// Optional evidence reference (URL, receipt ID, path, etc.).
    pub evidence: Option<String>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_record_review`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordReviewTransition {
    /// Target train metadata (`active_train` or matching `in_flight_trains` entry).
    pub train: TrainInfo,
    /// Newly appended review attestation record.
    pub review: TrainReviewRecord,
    /// Updated concert state with the attestation appended under `train_reviews[slug]` and epoch
    /// incremented.
    pub state: ConcertState,
}

/// Applies a pure `flip-train` transition.
///
/// # Errors
///
/// - Returns [`CoreError::Usage`] if deriving the next slug fails validation.
/// - Returns [`DomainError::TrainEmpty`] if the active train has zero boarded issues.
/// - Returns [`DomainError::TrainHasEjectionHolds`] if any issue boarded on the active train has
///   an active entry in `state.ejection_holds` (matched case-insensitively on normalized issue
///   keys).
/// - Returns [`DomainError::MaxInFlightTrainsReached`] if the count of unlanded trains in
///   `state.in_flight_trains` is `>= state.max_in_flight_trains()`.
/// - Returns [`DomainError::TrainSlugAlreadyExists`] if the target slug is already used by
///   `active_train`, `in_flight_trains`, or `landed_trains`.
pub fn apply_flip_train(
    state: &ConcertState,
    input: &FlipTrainInput,
) -> Result<FlipTrainTransition, CoreError> {
    let next_slug = match &input.next_slug {
        Some(slug) => slug.clone(),
        None => state.active_train.slug.next_slug()?,
    };

    validate_flip_train_preconditions(state)?;

    let already_used = state.active_train.slug == next_slug
        || state.in_flight_trains.iter().any(|t| t.slug == next_slug)
        || state.landed_trains.iter().any(|t| t.slug == next_slug);
    if already_used {
        return Err(DomainError::TrainSlugAlreadyExists {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: next_slug.as_str().to_owned(),
        }
        .into());
    }

    let mut previous_train = state.active_train.clone();
    previous_train.flipped_at = Some(input.now.clone());

    let new_active_train = TrainInfo {
        slug: next_slug.clone(),
        branch: next_slug.branch_name(&state.concert_id),
        worktree: next_slug.worktree_path(&state.worktrees_dir, &state.concert_id),
        base_ref: state.active_train.branch.clone(),
        adopted: false,
        created_at: input.now.clone(),
        flipped_at: None,
        landed_at: None,
    };

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);
    if is_unlanded_train(state, &previous_train) {
        next_state.in_flight_trains.push(previous_train.clone());
    }
    next_state.active_train = new_active_train.clone();
    next_state
        .train_issues
        .insert(next_slug.as_str().to_owned(), Vec::new());

    Ok(FlipTrainTransition {
        previous_train,
        new_active_train,
        state: next_state,
    })
}

fn validate_flip_train_preconditions(state: &ConcertState) -> Result<(), DomainError> {
    let active_slug = state.active_train.slug.as_str();
    let active_entries = state
        .train_issues
        .get(active_slug)
        .map_or(&[][..], Vec::as_slice);
    if active_entries.is_empty() {
        return Err(DomainError::TrainEmpty {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: active_slug.to_owned(),
        });
    }

    let held_normalized: BTreeSet<String> = state
        .ejection_holds
        .iter()
        .flat_map(|(key, hold)| [key.as_str(), hold.issue.as_str()])
        .filter(|raw| !raw.is_empty())
        .map(normalize_issue_key)
        .collect();

    if !held_normalized.is_empty() {
        let mut held_by_norm = BTreeMap::new();
        for entry in active_entries {
            let norm = normalize_issue_key(&entry.issue);
            if held_normalized.contains(&norm) {
                held_by_norm
                    .entry(norm)
                    .or_insert_with(|| entry.issue.clone());
            }
        }
        if !held_by_norm.is_empty() {
            return Err(DomainError::TrainHasEjectionHolds {
                concert_id: state.concert_id.as_str().to_owned(),
                slug: active_slug.to_owned(),
                held_issues: held_by_norm.into_values().collect(),
            });
        }
    }

    let unlanded_in_flight: Vec<String> = state
        .in_flight_trains
        .iter()
        .filter(|t| is_unlanded_train(state, t))
        .map(|t| t.slug.as_str().to_owned())
        .collect();
    if unlanded_in_flight.len() >= state.max_in_flight_trains() {
        return Err(DomainError::MaxInFlightTrainsReached {
            concert_id: state.concert_id.as_str().to_owned(),
            max_in_flight_trains: state.effective_train_limits().max_in_flight_trains,
            in_flight_trains: unlanded_in_flight,
        });
    }

    Ok(())
}

fn is_unlanded_train(state: &ConcertState, train: &TrainInfo) -> bool {
    train.landed_at.is_none() && !state.landed_trains.iter().any(|l| l.slug == train.slug)
}

/// Plans the Git ancestry checks required before marking `train_slug` landed.
///
/// Validates that `train_slug` is not already landed and exists in `in_flight_trains` or
/// `active_train`, then collects every non-ejected entry in `state.train_issues[slug]`:
/// entries with a recorded `merge_sha` are checked individually, while legacy adopted entries
/// without `merge_sha` require checking `refs/heads/<train_branch>`.
///
/// # Errors
///
/// - Returns [`DomainError::TrainAlreadyLanded`] if the train is already in `landed_trains`.
/// - Returns [`DomainError::TrainNotFound`] if the train slug does not exist in `state`.
pub fn plan_mark_landed_ancestry(
    state: &ConcertState,
    train_slug: &TrainSlug,
) -> Result<MarkLandedAncestryPlan, DomainError> {
    if state.landed_trains.iter().any(|t| t.slug == *train_slug) {
        return Err(DomainError::TrainAlreadyLanded {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: train_slug.as_str().to_owned(),
        });
    }

    let train = find_active_or_inflight_train(state, train_slug).ok_or_else(|| {
        DomainError::TrainNotFound {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: train_slug.as_str().to_owned(),
        }
    })?;

    let mut commit_checks = Vec::new();
    let mut adopted_without_sha = Vec::new();
    if let Some(entries) = state.train_issues.get(train_slug.as_str()) {
        for entry in entries {
            if let Some(sha) = entry
                .merge_sha
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                commit_checks.push(BoardedCommitCheck {
                    issue: entry.issue.clone(),
                    merge_sha: sha.to_owned(),
                });
            } else {
                adopted_without_sha.push(entry.issue.clone());
            }
        }
    }

    Ok(MarkLandedAncestryPlan {
        train_slug: train_slug.clone(),
        train_branch: train.branch,
        commit_checks,
        adopted_without_sha,
    })
}

/// Evaluates every ancestry check in `plan` using the caller-supplied `probe` callback.
///
/// Collects all unreached or missing entries so callers receive a complete report rather than
/// failing on only the first missing commit.
///
/// # Errors
///
/// Propagates any transport/adapter error `E` returned by `probe`. Domain ancestry failures are
/// returned in the inner `Result` as [`DomainError::TrainCommitsNotLanded`].
pub fn verify_mark_landed_ancestry<E>(
    concert_id: &crate::model::ConcertId,
    plan: &MarkLandedAncestryPlan,
    base_ref: &str,
    mut probe: impl FnMut(&str) -> Result<AncestryProbe, E>,
) -> Result<Result<(), DomainError>, E> {
    let mut unreached = Vec::new();

    for check in &plan.commit_checks {
        match probe(&check.merge_sha)? {
            AncestryProbe::Ancestor => {}
            AncestryProbe::NotAncestor { .. } => {
                unreached.push(format!("{} ({})", check.issue, check.merge_sha));
            }
            AncestryProbe::MissingCommit => {
                unreached.push(format!(
                    "{} ({}: commit not found in git)",
                    check.issue, check.merge_sha
                ));
            }
        }
    }

    if !plan.adopted_without_sha.is_empty() {
        let tip_ref = format!("refs/heads/{}", plan.train_branch);
        let issues_csv = plan.adopted_without_sha.join(", ");
        match probe(&tip_ref)? {
            AncestryProbe::Ancestor => {}
            AncestryProbe::NotAncestor {
                resolved_oid: Some(tip_oid),
            } => {
                unreached.push(format!("{issues_csv} (train tip {tip_ref} at {tip_oid})"));
            }
            AncestryProbe::NotAncestor { resolved_oid: None } => {
                unreached.push(format!("{issues_csv} (train tip {tip_ref})"));
            }
            AncestryProbe::MissingCommit => {
                unreached.push(format!("{issues_csv} (train branch {tip_ref} not found)"));
            }
        }
    }

    if unreached.is_empty() {
        Ok(Ok(()))
    } else {
        Ok(Err(DomainError::TrainCommitsNotLanded {
            concert_id: concert_id.as_str().to_owned(),
            slug: plan.train_slug.as_str().to_owned(),
            base_ref: base_ref.to_owned(),
            unreached,
        }))
    }
}

/// Validates that `train_slug` (`train_branch`) satisfies the concert's persisted (or fail-closed
/// default) review gate policy before `mark-landed` advances concert state.
///
/// When `review_policy.enabled` is `false`, returns `Ok(())`. Otherwise requires that every
/// reviewer in `review_policy.required_reviewers` has a latest attestation in
/// `state.train_reviews[train_slug]` whose commit SHA matches `train_tip_sha` and whose verdict is
/// [`ReviewVerdict::Ready`].
///
/// # Errors
///
/// Returns [`DomainError::ReviewGateFailed`] if the train branch tip is missing or any required
/// reviewer's latest attestation is missing, stale, or non-`READY`.
pub fn validate_mark_landed_review_gate(
    state: &ConcertState,
    train_slug: &TrainSlug,
    train_branch: &str,
    train_tip_sha: Option<&Oid>,
) -> Result<(), DomainError> {
    let policy = state.effective_review_policy();
    if !policy.enabled {
        return Ok(());
    }

    let slug = train_slug.as_str();
    let Some(tip_sha) = train_tip_sha else {
        return Err(DomainError::ReviewGateFailed(Box::new(ReviewGateFailure {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: slug.to_owned(),
            train_branch: train_branch.to_owned(),
            tip_sha: None,
            failures: vec![format!(
                "train branch 'refs/heads/{train_branch}' does not exist locally to verify review attestations"
            )],
        })));
    };

    let reviews = state.train_reviews.get(slug).map_or(&[][..], Vec::as_slice);
    let mut failures = Vec::new();
    for reviewer in &policy.required_reviewers {
        match reviews.iter().rev().find(|r| r.reviewer == *reviewer) {
            None => failures.push(format!(
                "reviewer '{reviewer}': missing READY attestation for {}",
                tip_sha.short()
            )),
            Some(latest) if latest.sha != *tip_sha => failures.push(format!(
                "reviewer '{reviewer}': stale attestation ({} at {}, current train HEAD is {})",
                latest.verdict,
                latest.sha.short(),
                tip_sha.short()
            )),
            Some(latest) if latest.verdict != ReviewVerdict::Ready => failures.push(format!(
                "reviewer '{reviewer}': latest verdict at {} is {} (expected READY)",
                tip_sha.short(),
                latest.verdict
            )),
            Some(_) => {}
        }
    }

    if !failures.is_empty() {
        return Err(DomainError::ReviewGateFailed(Box::new(ReviewGateFailure {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: slug.to_owned(),
            train_branch: train_branch.to_owned(),
            tip_sha: Some(tip_sha.as_str().to_owned()),
            failures,
        })));
    }

    Ok(())
}

/// Applies a pure `mark-landed` transition for either an in-flight train or the active train.
///
/// # Errors
///
/// - Returns [`DomainError::TrainAlreadyLanded`] if the train is already in `landed_trains`.
/// - Returns [`DomainError::TrainNotFound`] if the train slug does not exist in `state`.
pub fn apply_mark_landed(
    state: &ConcertState,
    input: &MarkLandedInput,
) -> Result<MarkLandedTransition, DomainError> {
    if state
        .landed_trains
        .iter()
        .any(|t| t.slug == input.train_slug)
    {
        return Err(DomainError::TrainAlreadyLanded {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: input.train_slug.as_str().to_owned(),
        });
    }

    let mut next_state = state.clone();
    if let Some(pos) = next_state
        .in_flight_trains
        .iter()
        .position(|t| t.slug == input.train_slug)
    {
        let mut landed = next_state.in_flight_trains.remove(pos);
        landed.landed_at = Some(input.now.clone());
        next_state.landed_trains.push(landed);
    } else if next_state.active_train.slug == input.train_slug {
        next_state.active_train.landed_at = Some(input.now.clone());
        next_state
            .landed_trains
            .push(next_state.active_train.clone());
    } else {
        return Err(DomainError::TrainNotFound {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: input.train_slug.as_str().to_owned(),
        });
    }

    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);

    Ok(MarkLandedTransition { state: next_state })
}

/// Validates that `(concert, train_slug, issue, merge_sha)` uniquely identifies a single current
/// boarding record on `train_slug` before any Git revert or state mutation occurs.
///
/// Matches Bash `locked_eject` boarding validation in `lib/symphony/conductor.sh`.
///
/// # Errors
///
/// Returns [`DomainError::TrainNotFound`] or [`DomainError::EjectValidationFailed`].
pub fn validate_eject_boarding(
    state: &ConcertState,
    train_slug: &TrainSlug,
    canonical_issue: &IssueId,
    merge_sha: &Oid,
) -> Result<(TrainInfo, TrainIssueRecord), DomainError> {
    let train_info = find_active_or_inflight_train(state, train_slug).ok_or_else(|| {
        DomainError::TrainNotFound {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: train_slug.as_str().to_owned(),
        }
    })?;

    let empty = Vec::new();
    let train_entries = state
        .train_issues
        .get(train_slug.as_str())
        .unwrap_or(&empty);
    let record = find_unique_boarding_record(state, train_slug, canonical_issue, train_entries)?;
    verify_boarding_merge_sha(
        train_slug,
        canonical_issue,
        merge_sha,
        record,
        train_entries,
    )?;
    Ok((train_info, record.clone()))
}

fn find_unique_boarding_record<'a>(
    state: &ConcertState,
    train_slug: &TrainSlug,
    canonical_issue: &IssueId,
    train_entries: &'a [TrainIssueRecord],
) -> Result<&'a TrainIssueRecord, DomainError> {
    let norm = canonical_issue.normalized();
    let matching: Vec<&TrainIssueRecord> = train_entries
        .iter()
        .filter(|entry| normalize_issue_key(&entry.issue) == norm)
        .collect();

    if matching.is_empty() {
        let mut other_trains: Vec<&str> = state
            .train_issues
            .iter()
            .filter(|(slug, entries)| {
                slug.as_str() != train_slug.as_str()
                    && entries
                        .iter()
                        .any(|e| normalize_issue_key(&e.issue) == norm)
            })
            .map(|(slug, _)| slug.as_str())
            .collect();
        other_trains.sort_unstable();
        let detail = if other_trains.is_empty() {
            format!(
                "issue '{}' has no current boarding record on train '{}' in concert '{}'",
                canonical_issue.as_str(),
                train_slug.as_str(),
                state.concert_id.as_str()
            )
        } else {
            format!(
                "issue '{}' has no current boarding record on train '{}' in concert '{}' (found on train: {})",
                canonical_issue.as_str(),
                train_slug.as_str(),
                state.concert_id.as_str(),
                other_trains.join(", ")
            )
        };
        return Err(DomainError::EjectValidationFailed { detail });
    }

    if matching.len() > 1 {
        return Err(DomainError::EjectValidationFailed {
            detail: format!(
                "ambiguous boarding records ({} entries) for '{}' on train '{}' in concert '{}'",
                matching.len(),
                canonical_issue.as_str(),
                train_slug.as_str(),
                state.concert_id.as_str()
            ),
        });
    }

    matching
        .into_iter()
        .next()
        .ok_or_else(|| DomainError::EjectValidationFailed {
            detail: "missing boarding record".to_owned(),
        })
}

fn verify_boarding_merge_sha(
    train_slug: &TrainSlug,
    canonical_issue: &IssueId,
    merge_sha: &Oid,
    record: &TrainIssueRecord,
    train_entries: &[TrainIssueRecord],
) -> Result<(), DomainError> {
    let Some(recorded_sha) = record.merge_sha.as_deref().filter(|s| !s.is_empty()) else {
        return Err(DomainError::EjectValidationFailed {
            detail: format!(
                "boarding record for '{}' on train '{}' has no recorded merge_sha (for example, an adopted entry) and cannot be verified",
                canonical_issue.as_str(),
                train_slug.as_str()
            ),
        });
    };

    if !recorded_sha.eq_ignore_ascii_case(merge_sha.as_str()) {
        let owners: Vec<&str> = train_entries
            .iter()
            .filter(|e| {
                e.merge_sha
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(merge_sha.as_str()))
            })
            .map(|e| e.issue.as_str())
            .collect();
        let expected_short: String = recorded_sha.chars().take(10).collect();
        let detail = if owners.is_empty() {
            format!(
                "merge commit {} does not match current boarding of '{}' on train '{}' (expected {expected_short})",
                merge_sha.short(),
                canonical_issue.as_str(),
                train_slug.as_str()
            )
        } else {
            format!(
                "merge commit {} belongs to {} on train '{}', not '{}' (expected {expected_short})",
                merge_sha.short(),
                owners.join(", "),
                train_slug.as_str(),
                canonical_issue.as_str()
            )
        };
        return Err(DomainError::EjectValidationFailed { detail });
    }

    let sha_match_count = train_entries
        .iter()
        .filter(|e| {
            e.merge_sha
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(merge_sha.as_str()))
        })
        .count();
    if sha_match_count != 1 {
        return Err(DomainError::EjectValidationFailed {
            detail: format!(
                "ambiguous merge commit {} matches {sha_match_count} boarding entries on train '{}'",
                merge_sha.short(),
                train_slug.as_str()
            ),
        });
    }

    Ok(())
}

/// Applies a pure `eject` transition after the merge commit has been validated and reverted.
///
/// Records durable `ejection_holds` for all `impacted_merged` and self-concert `impacted_claimed`
/// descendants while reporting foreign-concert claims separately under `impacted_foreign_claimed`.
///
/// # Errors
///
/// Returns [`DomainError`] if boarding identity validation fails.
pub fn apply_eject(
    dag_container: &DagContainer,
    state: &ConcertState,
    discoveries: &DiscoveriesContainer,
    all_claims: &[ClaimPayload],
    input: &EjectInput,
) -> Result<EjectTransition, DomainError> {
    let (train_info, record) =
        validate_eject_boarding(state, &input.train_slug, &input.issue, &input.merge_sha)?;

    let (self_claims, foreign_claims): (Vec<ClaimPayload>, Vec<ClaimPayload>) = all_claims
        .iter()
        .cloned()
        .partition(|c| c.concert_id == state.concert_id.as_str());

    let self_impact = compute_impacted_downstream(
        dag_container,
        &state.merged_tasks,
        &self_claims,
        input.issue.as_str(),
    );
    let foreign_impact = compute_impacted_downstream(
        dag_container,
        &state.merged_tasks,
        &foreign_claims,
        input.issue.as_str(),
    );

    let orig_branch = record.branch.filter(|b| !b.is_empty());
    let ticket = build_eject_ticket(
        discoveries.next_ticket_id(),
        &train_info.branch,
        orig_branch.clone(),
        input,
        &self_impact.impacted,
        &self_impact.impacted_merged,
        &self_impact.impacted_claimed,
        &foreign_impact.impacted_claimed,
    );

    let mut next_disc = discoveries.clone();
    next_disc.next_seq = next_disc.next_seq.saturating_add(1);
    next_disc.tickets.push(ticket.clone());

    let next_state = build_post_eject_state(
        state,
        input,
        &ticket.id,
        orig_branch,
        &self_impact.impacted,
        &self_impact.impacted_merged,
        &self_impact.impacted_claimed,
        &foreign_impact.impacted_claimed,
    );

    Ok(EjectTransition {
        state: next_state,
        discoveries: next_disc,
        ticket,
        train_branch: train_info.branch,
        impacted_downstream: self_impact.impacted,
        impacted_merged: self_impact.impacted_merged,
        impacted_claimed: self_impact.impacted_claimed,
        impacted_foreign_claimed: foreign_impact.impacted_claimed,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "pure ticket builder avoids extra wrapper allocation"
)]
fn build_eject_ticket(
    ticket_id: String,
    train_branch: &str,
    orig_branch: Option<String>,
    input: &EjectInput,
    impacted_downstream: &[String],
    impacted_merged: &[String],
    impacted_claimed: &[String],
    impacted_foreign_claimed: &[String],
) -> DiscoveryTicket {
    DiscoveryTicket {
        id: ticket_id,
        issue: Some(input.issue.as_str().to_owned()),
        issue_num: Some(input.issue.number()),
        kind: DiscoveryKind::Failed,
        reason: format!(
            "ejected from {train_branch} ({} -> revert {}): {}",
            input.merge_sha.short(),
            input.revert_sha.short(),
            input.reason
        ),
        evidence: None,
        branch: orig_branch,
        impacted_downstream: Some(impacted_downstream.to_vec()),
        impacted_merged: Some(impacted_merged.to_vec()),
        impacted_claimed: Some(impacted_claimed.to_vec()),
        impacted_foreign_claimed: Some(impacted_foreign_claimed.to_vec()),
        status: DiscoveryStatus::Open,
        created_at: input.now.clone(),
        resolved_at: None,
        resolution: None,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "pure state builder splits apply_eject cleanly"
)]
fn build_post_eject_state(
    state: &ConcertState,
    input: &EjectInput,
    ticket_id: &str,
    orig_branch: Option<String>,
    impacted_downstream: &[String],
    impacted_merged: &[String],
    impacted_claimed: &[String],
    impacted_foreign_claimed: &[String],
) -> ConcertState {
    let norm = input.issue.normalized();
    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);
    next_state
        .merged_tasks
        .retain(|id| normalize_issue_key(id) != norm);
    if let Some(list) = next_state.train_issues.get_mut(input.train_slug.as_str()) {
        list.retain(|entry| normalize_issue_key(&entry.issue) != norm);
    }
    next_state
        .ejection_holds
        .retain(|k, _| normalize_issue_key(k) != norm);

    for desc in impacted_merged {
        upsert_ejection_hold(
            &mut next_state,
            desc,
            EjectionHoldStatus::Merged,
            input.issue.as_str(),
            ticket_id,
            &input.reason,
            &input.now,
        );
    }
    for desc in impacted_claimed {
        upsert_ejection_hold(
            &mut next_state,
            desc,
            EjectionHoldStatus::Claimed,
            input.issue.as_str(),
            ticket_id,
            &input.reason,
            &input.now,
        );
    }

    next_state.parked_tasks.insert(
        input.issue.as_str().to_owned(),
        ParkedTask {
            issue: input.issue.as_str().to_owned(),
            issue_num: input.issue.number(),
            kind: DiscoveryKind::Failed,
            reason: input.reason.clone(),
            branch: orig_branch,
            worktree: None,
            ticket_id: ticket_id.to_owned(),
            parked_at: input.now.clone(),
        },
    );

    next_state.ejected_tasks.push(EjectedTaskRecord {
        issue: input.issue.as_str().to_owned(),
        train: input.train_slug.as_str().to_owned(),
        merge_sha: input.merge_sha.as_str().to_owned(),
        revert_sha: input.revert_sha.as_str().to_owned(),
        reason: input.reason.clone(),
        ejected_at: input.now.clone(),
        impacted_downstream: impacted_downstream.to_vec(),
        impacted_merged: impacted_merged.to_vec(),
        impacted_claimed: impacted_claimed.to_vec(),
        impacted_foreign_claimed: impacted_foreign_claimed.to_vec(),
    });
    next_state
}

/// Applies a pure `reconcile` transition, verifying that the issue carries an active ejection hold
/// and that every prerequisite is now transitively satisfied and hold-free.
///
/// # Errors
///
/// - Returns [`DomainError::NoActiveEjectionHold`] if `input.issue` has no active hold.
/// - Returns [`DomainError::PrerequisitesUnsatisfied`] if any prerequisite is still unsatisfied or
///   held.
pub fn apply_reconcile(
    dag_container: &DagContainer,
    state: &ConcertState,
    all_claims: &[ClaimPayload],
    other_concerts_merged: &[String],
    input: &ReconcileInput,
) -> Result<ReconcileTransition, DomainError> {
    let norm = input.issue.normalized();
    if !state
        .ejection_holds
        .keys()
        .any(|k| normalize_issue_key(k) == norm)
    {
        return Err(DomainError::NoActiveEjectionHold {
            concert_id: state.concert_id.as_str().to_owned(),
            issue: input.issue.as_str().to_owned(),
        });
    }

    let prereq = check_prereqs_satisfied(
        dag_container,
        &FrontierContext::from_state(state),
        input.issue.as_str(),
    );
    if !prereq.ok {
        return Err(DomainError::PrerequisitesUnsatisfied {
            issue: input.issue.as_str().to_owned(),
            unsatisfied: prereq.unsatisfied,
        });
    }

    let before_details = compute_frontier_details(
        dag_container,
        &FrontierContext::from_state(state),
        all_claims,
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
    next_state
        .ejection_holds
        .retain(|k, _| normalize_issue_key(k) != norm);
    next_state.reconciled_tasks.push(ReconciledTaskRecord {
        issue: input.issue.as_str().to_owned(),
        reason: input.reason.clone().filter(|s| !s.is_empty()),
        reconciled_at: input.now.clone(),
    });

    let after_details = compute_frontier_details(
        dag_container,
        &FrontierContext::from_state(&next_state),
        all_claims,
        other_concerts_merged,
    );
    let newly_unlocked: Vec<FrontierEntry> = after_details
        .eligible
        .iter()
        .filter(|e| !before_ids.contains(&e.id))
        .cloned()
        .collect();
    let remaining_ejection_holds: Vec<String> = next_state.ejection_holds.keys().cloned().collect();

    Ok(ReconcileTransition {
        state: next_state,
        newly_unlocked,
        frontier_remaining: after_details.eligible.len(),
        remaining_ejection_holds,
    })
}

/// Locates an active or in-flight train eligible for review attestation.
///
/// Rejects trains that have already been marked landed (including an active train marked landed
/// directly) before returning a match.
///
/// # Errors
///
/// - Returns [`DomainError::TrainAlreadyLanded`] if the train is already landed.
/// - Returns [`DomainError::TrainNotFound`] if the train slug does not exist in `state`.
pub fn find_reviewable_train(
    state: &ConcertState,
    train_slug: &TrainSlug,
) -> Result<TrainInfo, DomainError> {
    let is_landed = state.landed_trains.iter().any(|t| t.slug == *train_slug)
        || (state.active_train.slug == *train_slug && state.active_train.landed_at.is_some());
    if is_landed {
        return Err(DomainError::TrainAlreadyLanded {
            concert_id: state.concert_id.as_str().to_owned(),
            slug: train_slug.as_str().to_owned(),
        });
    }
    find_active_or_inflight_train(state, train_slug).ok_or_else(|| DomainError::TrainNotFound {
        concert_id: state.concert_id.as_str().to_owned(),
        slug: train_slug.as_str().to_owned(),
    })
}

/// Applies a pure `record-review` transition, binding a canonical Baker Street verdict to the
/// live HEAD commit OID of an active or in-flight train.
///
/// # Errors
///
/// - Returns [`CoreError::Usage`] if `input.reviewer` is empty or whitespace-only.
/// - Returns [`DomainError::TrainAlreadyLanded`] if the train is already landed.
/// - Returns [`DomainError::TrainNotFound`] if the train does not exist in `state`.
/// - Returns [`DomainError::ReviewShaMismatch`] if `input.sha != input.train_head_sha`.
pub fn apply_record_review(
    state: &ConcertState,
    input: &RecordReviewInput,
) -> Result<RecordReviewTransition, CoreError> {
    let reviewer = input.reviewer.trim();
    if reviewer.is_empty() {
        return Err(UsageError::InvalidPayload {
            detail: "reviewer must not be empty".to_owned(),
        }
        .into());
    }

    let train = find_reviewable_train(state, &input.train_slug)?;
    if input.sha != input.train_head_sha {
        return Err(DomainError::ReviewShaMismatch {
            train_slug: train.slug.as_str().to_owned(),
            provided_sha: input.sha.as_str().to_owned(),
            train_head_sha: input.train_head_sha.as_str().to_owned(),
        }
        .into());
    }

    let review = TrainReviewRecord {
        reviewer: reviewer.to_owned(),
        verdict: input.verdict,
        sha: input.sha.clone(),
        evidence: input.evidence.clone().filter(|s| !s.is_empty()),
        recorded_at: input.now.clone(),
    };

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);
    next_state
        .train_reviews
        .entry(train.slug.as_str().to_owned())
        .or_default()
        .push(review.clone());

    Ok(RecordReviewTransition {
        train,
        review,
        state: next_state,
    })
}

/// Computes live review status for `train_slug` by comparing the latest recorded attestation's
/// `sha` against the live `refs/heads/<branch>` commit OID (`None` when the branch ref is absent).
pub fn compute_train_review_status(
    state: &ConcertState,
    train_slug: &TrainSlug,
    live_head_sha: Option<&Oid>,
) -> TrainReviewStatus {
    let latest_review = state
        .train_reviews
        .get(train_slug.as_str())
        .and_then(|records| records.last())
        .cloned();
    let review_current = match (&latest_review, live_head_sha) {
        (Some(review), Some(head)) => review.sha == *head,
        _ => false,
    };
    TrainReviewStatus {
        latest_review,
        review_current,
    }
}

fn find_active_or_inflight_train(state: &ConcertState, slug: &TrainSlug) -> Option<TrainInfo> {
    if state.active_train.slug == *slug {
        return Some(state.active_train.clone());
    }
    state
        .in_flight_trains
        .iter()
        .find(|t| t.slug == *slug)
        .cloned()
}

fn upsert_ejection_hold(
    state: &mut ConcertState,
    descendant: &str,
    status: EjectionHoldStatus,
    ejected_issue: &str,
    ticket_id: &str,
    reason: &str,
    now: &str,
) {
    let mut prereqs = state
        .ejection_holds
        .get(descendant)
        .map_or_default(|h| h.ejected_prerequisites.clone());
    if !prereqs.iter().any(|p| p == ejected_issue) {
        prereqs.push(ejected_issue.to_owned());
        prereqs.sort();
    }
    state.ejection_holds.insert(
        descendant.to_owned(),
        EjectionHold {
            issue: descendant.to_owned(),
            status,
            ejected_prerequisites: prereqs,
            reason: format!(
                "prerequisite {ejected_issue} was ejected (ticket {ticket_id}): {reason}"
            ),
            ticket_id: ticket_id.to_owned(),
            held_at: now.to_owned(),
        },
    );
}
