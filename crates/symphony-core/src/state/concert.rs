//! Pure concert initialization, DAG refresh, and issue selector resolution transitions.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{CoreError, DomainError, UsageError};
use crate::graph::{
    DagContainerSpec, FrontierContext, FrontierDetails, build_dag_container,
    compute_frontier_details, resolve_execution_repo,
};
use crate::metadata::SCHEMA_VERSION;
use crate::model::identifiers::{issue_number_of, normalize_issue_key};
use crate::model::{
    ClaimPayload, ConcertId, ConcertState, DagAdmission, DagContainer, DiscoveriesContainer,
    IssueId, IssueSelector, Oid, RepoSlug, ReviewPolicy, TaskaliskDag, TrainInfo, TrainIssueRecord,
    TrainLimits, TrainSlug,
};

/// A pre-boarded issue supplied via `init --boarded <issue>[=<merge_sha>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardedIssueSpec {
    /// Raw issue selector (`owner/repo#N` or bare numeric).
    pub selector: IssueSelector,
    /// Optional validated merge commit OID when adopting an existing train.
    pub merge_sha: Option<Oid>,
}

/// Pure input for initializing a new concert.
#[derive(Debug, Clone)]
pub struct InitInput {
    /// Concert identifier.
    pub concert_id: ConcertId,
    /// Optional roadmap issue reference.
    pub roadmap: Option<String>,
    /// Explicit `--repo` execution repository override, if provided.
    pub explicit_repo: Option<RepoSlug>,
    /// Operator `--sem-capacity` configuration.
    pub sem_capacities: BTreeMap<String, u64>,
    /// Managed worktrees base directory.
    pub worktrees_dir: String,
    /// Optional remote name for multi-clone coordination.
    pub remote: Option<String>,
    /// Base branch name (e.g. `main`).
    pub base_branch: String,
    /// Optional operator-configured pre-boarding verification command (`--verify-cmd`).
    pub verify_cmd: Option<String>,
    /// Initial train slug (defaults to `a` when not adopting).
    pub train_slug: TrainSlug,
    /// Active train branch name (`train/<cid>/<slug>` or adopted branch).
    pub train_branch: String,
    /// Active train worktree path.
    pub train_worktree: String,
    /// Whether the active train adopted an existing branch.
    pub adopted_train: bool,
    /// Pre-boarded issues to record at initialization.
    pub boarded: Vec<BoardedIssueSpec>,
    /// Ingestion source tag (`taskalisk`, `dag-file`, `dag-file+plan`).
    pub dag_source_kind: String,
    /// Optional Parley receipt path.
    pub receipt: Option<String>,
    /// Validated Taskalisk DAG.
    pub dag: TaskaliskDag,
    /// Pre-evaluated admission record for the DAG.
    pub admission: DagAdmission,
    /// Configured hard train boarding limits persisted in concert state.
    pub train_limits: TrainLimits,
    /// Configured review gate policy persisted in concert state.
    pub review_policy: ReviewPolicy,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Pure output of [`init_concert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitTransition {
    /// Initialized `schema_version: 2` concert state at `epoch: 1`.
    pub state: ConcertState,
    /// Initialized `schema_version: 2` DAG container.
    pub dag_container: DagContainer,
    /// Initialized empty `schema_version: 1` discoveries container.
    pub discoveries: DiscoveriesContainer,
    /// Initial rolling frontier details.
    pub frontier: FrontierDetails,
}

/// Pure input for refreshing a concert's DAG (`refresh-dag`).
#[derive(Debug, Clone)]
pub struct RefreshDagInput {
    /// Optional roadmap override (preserves existing roadmap when `None`).
    pub roadmap: Option<String>,
    /// Optional explicit `--repo` override.
    pub explicit_repo: Option<RepoSlug>,
    /// Optional `--sem-capacity` overrides merged over existing state capacities.
    pub sem_capacities_override: BTreeMap<String, u64>,
    /// Ingestion source tag (`taskalisk`, `dag-file`, `dag-file+plan`).
    pub dag_source_kind: String,
    /// Optional Parley receipt path.
    pub receipt: Option<String>,
    /// Validated incoming Taskalisk DAG.
    pub dag: TaskaliskDag,
    /// Pre-evaluated admission metadata for the incoming DAG.
    pub admission: DagAdmission,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Pure output of [`apply_refresh_dag`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshDagTransition {
    /// Updated concert state with incremented epoch.
    pub state: ConcertState,
    /// New DAG container replacing the concert's DAG ref.
    pub dag_container: DagContainer,
    /// Recomputed rolling frontier details.
    pub frontier: FrontierDetails,
}

/// Resolves an [`IssueSelector`] against the concert DAG, state, and active claims.
///
/// Refuses ambiguous bare numeric selectors with [`UsageError::AmbiguousIssueSelector`] (exit 2)
/// before any mutation occurs. Matches Bash `resolve_issue_selector_or_die`.
///
/// # Errors
///
/// - Returns [`UsageError::AmbiguousIssueSelector`] if a bare numeric selector matches more than
///   one qualified issue.
/// - Returns [`UsageError::UnresolvedIssueSelector`] if a bare numeric selector matches zero known
///   issues and no `execution_repo` is available.
/// - Returns [`UsageError::InvalidIssueId`] if a matched ID cannot be parsed as a qualified
///   [`IssueId`].
pub fn resolve_issue_selector(
    dag_container: &DagContainer,
    state: Option<&ConcertState>,
    all_claims: &[ClaimPayload],
    selector: &IssueSelector,
) -> Result<IssueId, UsageError> {
    let mut known_by_norm: BTreeMap<String, String> = BTreeMap::new();
    let mut record = |raw: &str| {
        if !raw.is_empty() {
            known_by_norm
                .entry(normalize_issue_key(raw))
                .or_insert_with(|| raw.to_owned());
        }
    };

    for node in &dag_container.dag.nodes {
        record(&node.id);
    }
    if let Some(st) = state {
        for id in &st.merged_tasks {
            record(id);
        }
        for key in st.parked_tasks.keys() {
            record(key);
        }
        for key in st.ejection_holds.keys() {
            record(key);
        }
    }
    for claim in all_claims {
        record(&claim.issue);
    }

    let exec_repo_str = state
        .and_then(|s| s.execution_repo.as_ref().map(RepoSlug::as_str))
        .or(dag_container.execution_repo.as_deref())
        .or(dag_container.dag.source.repository.as_deref())
        .filter(|s| !s.is_empty());

    match selector {
        IssueSelector::Qualified(id) => {
            if let Some(matched) = known_by_norm.get(id.normalized()) {
                IssueId::parse(matched)
            } else {
                Ok(id.clone())
            }
        }
        IssueSelector::Numeric { raw, number } => {
            let mut matches: Vec<String> = known_by_norm
                .values()
                .filter(|id| issue_number_of(id) == Some(*number))
                .cloned()
                .collect();
            matches.sort();

            if matches.len() > 1 {
                return Err(UsageError::AmbiguousIssueSelector {
                    raw: raw.clone(),
                    issue_num: *number,
                    matches,
                });
            }
            if let Some(only) = matches.into_iter().next() {
                return IssueId::parse(&only);
            }
            if let Some(repo_str) = exec_repo_str {
                let repo = RepoSlug::parse(repo_str)?;
                return Ok(IssueId::from_parts(repo, *number));
            }
            Err(UsageError::UnresolvedIssueSelector {
                raw: raw.clone(),
                issue_num: *number,
            })
        }
    }
}

/// Initializes a new concert's state, DAG container, discoveries queue, and initial frontier.
///
/// # Errors
///
/// - Returns [`CoreError::Usage`] if execution repository scoping or `--boarded` selectors fail.
/// - Returns [`CoreError::Domain`] if duplicate `--boarded` merge SHAs are supplied.
pub fn init_concert(
    input: InitInput,
    existing_claims: &[ClaimPayload],
    other_concerts_merged: &[String],
) -> Result<InitTransition, CoreError> {
    let exec_repo = resolve_execution_repo(&input.dag, input.explicit_repo.as_ref(), None)?;
    let dag_container = build_dag_container(
        &DagContainerSpec {
            concert_id: &input.concert_id,
            roadmap: input.roadmap.as_deref(),
            source_kind: &input.dag_source_kind,
            receipt: input.receipt.as_deref(),
            execution_repo: exec_repo.as_ref(),
            captured_at: &input.now,
        },
        input.dag,
        input.admission,
    );

    let train_limits = input.train_limits.validate()?;

    let mut seen_shas = BTreeSet::new();
    let mut merged_tasks = Vec::new();
    let mut train_list = Vec::new();
    for spec in &input.boarded {
        let canonical = resolve_issue_selector(&dag_container, None, &[], &spec.selector)?;
        let id_str = canonical.as_str().to_owned();
        if !merged_tasks.contains(&id_str) {
            merged_tasks.push(id_str.clone());
        }
        if !train_list
            .iter()
            .any(|r: &TrainIssueRecord| r.issue == id_str)
        {
            if let Some(sha) = &spec.merge_sha
                && !seen_shas.insert(sha.as_str().to_owned())
            {
                return Err(DomainError::DuplicateBoardedMergeSha {
                    merge_sha: sha.as_str().to_owned(),
                }
                .into());
            }
            train_list.push(TrainIssueRecord {
                issue: id_str,
                issue_num: canonical.number(),
                branch: None,
                merge_sha: spec.merge_sha.as_ref().map(|oid| oid.as_str().to_owned()),
                adopted: Some(true),
                merged_at: input.now.clone(),
            });
        }
    }

    let mut train_issues = BTreeMap::new();
    train_issues.insert(input.train_slug.as_str().to_owned(), train_list);

    let state = ConcertState {
        schema_version: SCHEMA_VERSION,
        concert_id: input.concert_id.clone(),
        roadmap: input.roadmap.filter(|s| !s.is_empty()),
        execution_repo: exec_repo,
        sem_capacities: input.sem_capacities,
        worktrees_dir: input.worktrees_dir,
        remote: input.remote.filter(|s| !s.is_empty()),
        base_branch: input.base_branch.clone(),
        verify_cmd: input.verify_cmd.filter(|s| !s.trim().is_empty()),
        epoch: 1,
        created_at: input.now.clone(),
        updated_at: input.now.clone(),
        active_train: TrainInfo {
            slug: input.train_slug,
            branch: input.train_branch,
            worktree: input.train_worktree,
            base_ref: input.base_branch,
            adopted: input.adopted_train,
            created_at: input.now,
            flipped_at: None,
            landed_at: None,
        },
        in_flight_trains: Vec::new(),
        landed_trains: Vec::new(),
        merged_tasks,
        parked_tasks: BTreeMap::new(),
        ejection_holds: BTreeMap::new(),
        reconciled_tasks: Vec::new(),
        train_issues,
        train_reviews: BTreeMap::new(),
        ejected_tasks: Vec::new(),
        train_limits: Some(train_limits),
        review_policy: Some(input.review_policy),
    };

    let discoveries = DiscoveriesContainer::new(input.concert_id);
    let frontier = compute_frontier_details(
        &dag_container,
        &FrontierContext::from_state(&state),
        existing_claims,
        other_concerts_merged,
    );

    Ok(InitTransition {
        state,
        dag_container,
        discoveries,
        frontier,
    })
}

/// Applies a pure `refresh-dag` transition, preserving execution repository invariants and
/// bumping `state.epoch`.
///
/// # Errors
///
/// - Returns [`DomainError::ExecutionRepoChanged`] (exit 1) if the incoming DAG targets a
///   different repository than `state.execution_repo`.
/// - Returns [`CoreError::Usage`] (exit 2) on ambiguous or conflicting execution scope.
pub fn apply_refresh_dag(
    state: &ConcertState,
    input: RefreshDagInput,
    all_claims: &[ClaimPayload],
    other_concerts_merged: &[String],
) -> Result<RefreshDagTransition, CoreError> {
    let exec_repo = resolve_execution_repo(
        &input.dag,
        input.explicit_repo.as_ref(),
        state.execution_repo.as_ref(),
    )?;

    let mut merged_caps = state.sem_capacities.clone();
    for (k, v) in input.sem_capacities_override {
        merged_caps.insert(k, v);
    }

    let effective_roadmap = input
        .roadmap
        .filter(|s| !s.is_empty())
        .or_else(|| state.roadmap.clone());

    let dag_container = build_dag_container(
        &DagContainerSpec {
            concert_id: &state.concert_id,
            roadmap: effective_roadmap.as_deref(),
            source_kind: &input.dag_source_kind,
            receipt: input.receipt.as_deref(),
            execution_repo: exec_repo.as_ref(),
            captured_at: &input.now,
        },
        input.dag,
        input.admission,
    );

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at = input.now;
    next_state.sem_capacities = merged_caps;
    if effective_roadmap.is_some() {
        next_state.roadmap = effective_roadmap;
    }
    if exec_repo.is_some() {
        next_state.execution_repo = exec_repo;
    }

    let frontier = compute_frontier_details(
        &dag_container,
        &FrontierContext::from_state(&next_state),
        all_claims,
        other_concerts_merged,
    );

    Ok(RefreshDagTransition {
        state: next_state,
        dag_container,
        frontier,
    })
}
