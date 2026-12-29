//! Authoritative rolling frontier evaluation, `.holds`/`.meters` admission checks,
//! transitive prerequisite satisfaction, and iterative downstream impact analysis.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::json::{JsonObject, JsonValue};
use crate::model::identifiers::{issue_number_of, normalize_issue_key, repo_of_issue};
use crate::model::state::str_vec_to_json;
use crate::model::{
    AdmissionNode, ClaimPayload, ConcertState, DagContainer, DagNode, EjectionHold, MeterRequest,
    RepoSlug, TrainIssueRecord,
};

/// Sentinel rank/index value matching Bash `999999` fallback when sorting unranked nodes.
const UNRANKED_SORT_SENTINEL: u64 = 999_999;

/// Read-only state context required to evaluate the frontier (supports both full
/// [`ConcertState`] and minimal empty-state probes).
#[derive(Debug, Clone, Default)]
pub struct FrontierContext<'a> {
    /// Declared execution repository (`owner/repo`), if any.
    pub execution_repo: Option<&'a str>,
    /// Operator semaphore capacities from concert state.
    pub sem_capacities: Option<&'a BTreeMap<String, u64>>,
    /// Merged tasks in this concert.
    pub merged_tasks: &'a [String],
    /// Parked task keys in this concert.
    pub parked_keys: Vec<String>,
    /// Active ejection holds keyed by original issue ID.
    pub ejection_holds: Option<&'a BTreeMap<String, EjectionHold>>,
}

impl<'a> FrontierContext<'a> {
    /// Builds a [`FrontierContext`] directly from a [`ConcertState`].
    pub fn from_state(state: &'a ConcertState) -> Self {
        Self {
            execution_repo: state
                .execution_repo
                .as_ref()
                .map(crate::model::RepoSlug::as_str),
            sem_capacities: Some(&state.sem_capacities),
            merged_tasks: state.merged_tasks.as_slice(),
            parked_keys: state.parked_tasks.keys().cloned().collect(),
            ejection_holds: Some(&state.ejection_holds),
        }
    }
}

/// An eligible (claimable) task on the ranked rolling frontier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierEntry {
    /// Original canonical issue identifier from the DAG node.
    pub id: String,
    /// Numeric issue number (0 when non-numeric).
    pub issue_num: u64,
    /// Issue title.
    pub title: String,
    /// Topological wave index.
    pub wave: u64,
    /// Optional Taskalisk rank.
    pub rank: Option<u64>,
    /// Whether this node lies on the DAG critical path.
    pub on_critical_path: bool,
    /// Number of distinct direct downstream dependents.
    pub unlocks_count: usize,
    /// Taskalisk exclusive `.holds` keys required by this task.
    pub holds: Vec<String>,
    /// Taskalisk capacity-limited `.meters` required by this task.
    pub meters: Vec<MeterRequest>,
}

impl FrontierEntry {
    /// Serializes this [`FrontierEntry`] to wire-compatible JSON matching Bash `frontier --json`.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("id".to_owned(), JsonValue::from(self.id.as_str()));
        map.insert("issue_num".to_owned(), JsonValue::from(self.issue_num));
        map.insert("title".to_owned(), JsonValue::from(self.title.as_str()));
        map.insert("wave".to_owned(), JsonValue::from(self.wave));
        map.insert("rank".to_owned(), JsonValue::from(self.rank));
        map.insert(
            "on_critical_path".to_owned(),
            JsonValue::from(self.on_critical_path),
        );
        map.insert(
            "unlocks_count".to_owned(),
            JsonValue::from(u64::try_from(self.unlocks_count).unwrap_or(u64::MAX)),
        );
        map.insert("holds".to_owned(), str_vec_to_json(&self.holds));
        map.insert(
            "meters".to_owned(),
            JsonValue::Array(self.meters.iter().map(MeterRequest::to_json).collect()),
        );
        JsonValue::Object(map)
    }
}

/// A prerequisite-ready task withheld by dispatch holds, `.holds` conflicts, or `.meters` limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithheldEntry {
    /// Underlying frontier task metadata.
    pub entry: FrontierEntry,
    /// Actionable reasons explaining why this task cannot currently be dispatched.
    pub reasons: Vec<String>,
}

impl WithheldEntry {
    /// Serializes this [`WithheldEntry`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut obj = match self.entry.to_json() {
            JsonValue::Object(map) => map,
            _ => JsonObject::new(),
        };
        obj.insert("reasons".to_owned(), str_vec_to_json(&self.reasons));
        JsonValue::Object(obj)
    }
}

/// Full result of evaluating the rolling frontier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierDetails {
    /// Ranked claimable tasks with zero hold/meter/dispatch conflicts.
    pub eligible: Vec<FrontierEntry>,
    /// Prerequisite-ready tasks currently withheld with actionable reasons.
    pub withheld: Vec<WithheldEntry>,
    /// Normalized IDs of nodes transitively satisfied and hold-free.
    pub effective_satisfied: BTreeSet<String>,
    /// Normalized IDs of nodes tainted by an unsatisfied, parked, or ejection-held ancestor.
    pub tainted: BTreeSet<String>,
}

/// Result of checking whether all prerequisites of a target issue are satisfied and hold-free.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrereqCheck {
    /// `true` iff every direct (and therefore transitive) prerequisite is effectively satisfied.
    pub ok: bool,
    /// Direct prerequisites that are unsatisfied or tainted.
    pub unsatisfied: Vec<String>,
}

/// Downstream ejection impact analysis result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownstreamImpact {
    /// All reachable downstream descendants (canonical DAG casing when known).
    pub all_descendants: Vec<String>,
    /// Descendants present in `state.merged_tasks`.
    pub impacted_merged: Vec<String>,
    /// Descendants present in the supplied `claims` slice.
    pub impacted_claimed: Vec<String>,
    /// Sorted deduplicated union of `impacted_merged` and `impacted_claimed`.
    pub impacted: Vec<String>,
}

/// Evaluates whether two Taskalisk `.holds` keys conflict across repositories `repo_a` and `repo_b`.
///
/// - `host/*` keys are global across all repositories.
/// - Non-`host/` keys are repo-local: they conflict only within the same repository (or when
///   either repository scope is empty).
/// - Conflicts include exact matches, trailing-slash normalized matches, and subtree prefix
///   containment (e.g. `device/gpu` overlaps `device/gpu/0`, `docs/` overlaps `docs/plans`).
pub fn hold_conflicts(repo_a: &str, key_a: &str, repo_b: &str, key_b: &str) -> bool {
    let host_a = key_a.starts_with("host/");
    let host_b = key_b.starts_with("host/");
    if host_a != host_b {
        return false;
    }
    if !host_a && !repo_a.is_empty() && !repo_b.is_empty() && repo_a != repo_b {
        return false;
    }
    let trimmed_a = key_a.trim_end_matches('/');
    let trimmed_b = key_b.trim_end_matches('/');
    key_a == key_b
        || trimmed_a == trimmed_b
        || (key_a.ends_with('/') && key_b.starts_with(key_a))
        || (key_b.ends_with('/') && key_a.starts_with(key_b))
        || is_slash_prefix(trimmed_a, key_b)
        || is_slash_prefix(trimmed_b, key_a)
}

fn is_slash_prefix(prefix: &str, candidate: &str) -> bool {
    candidate
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Computes the ranked eligible frontier, withheld tasks, effective satisfaction set, and
/// transitive taint set with 100% behavioral parity to Bash `compute_frontier_details_json`.
///
/// Uses iterative BFS reachability so deep DAG chains (100+ / 1000+ nodes) never stack overflow.
pub fn compute_frontier_details(
    dag_container: &DagContainer,
    ctx: &FrontierContext<'_>,
    all_claims: &[ClaimPayload],
    other_concerts_merged: &[String],
) -> FrontierDetails {
    let dag = &dag_container.dag;
    let edges = dag.all_normalized_edges();
    let (outgoing, incoming) = build_adjacency(&edges);

    let exec_repo = ctx
        .execution_repo
        .or(dag_container.execution_repo.as_deref())
        .or(dag.source.repository.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();

    let merged: BTreeSet<String> = ctx
        .merged_tasks
        .iter()
        .map(|s| normalize_issue_key(s))
        .collect();
    let other_m: BTreeSet<String> = other_concerts_merged
        .iter()
        .map(|s| normalize_issue_key(s))
        .collect();
    let parked: BTreeSet<String> = ctx
        .parked_keys
        .iter()
        .map(|s| normalize_issue_key(s))
        .collect();
    let ej_holds: BTreeMap<String, &EjectionHold> = ctx
        .ejection_holds
        .into_iter()
        .flatten()
        .map(|(k, v)| (normalize_issue_key(k), v))
        .collect();
    let claimed_ids: BTreeSet<String> = all_claims
        .iter()
        .map(|c| normalize_issue_key(&c.issue))
        .collect();

    let (effective_satisfied, tainted) =
        compute_transitive_satisfaction(&dag.nodes, &outgoing, &merged, &parked, &ej_holds);

    let mut excluded_ids = BTreeSet::new();
    excluded_ids.extend(merged.iter().cloned());
    excluded_ids.extend(other_m.iter().cloned());
    excluded_ids.extend(parked.iter().cloned());
    excluded_ids.extend(claimed_ids.iter().cloned());

    let cpath: BTreeSet<String> = dag
        .critical_path
        .iter()
        .map(|s| normalize_issue_key(s))
        .collect();
    let orig_frontier: BTreeMap<String, u64> = dag
        .frontier
        .iter()
        .enumerate()
        .map(|(idx, id)| {
            (
                normalize_issue_key(id),
                u64::try_from(idx).unwrap_or(u64::MAX),
            )
        })
        .collect();

    let adm_nodes: BTreeMap<String, &AdmissionNode> =
        dag_container.admission.as_ref().map_or_default(|a| {
            a.nodes
                .iter()
                .map(|(k, v)| (normalize_issue_key(k), v))
                .collect()
        });
    let dag_node_map: BTreeMap<String, &DagNode> = dag
        .nodes
        .iter()
        .map(|n| (normalize_issue_key(&n.id), n))
        .collect();

    let sem_caps = merge_sem_capacities(dag_container, ctx.sem_capacities);
    let (active_holds, active_meters) =
        collect_active_reservations(all_claims, &adm_nodes, &dag_node_map);

    let eval_ctx = NodeEvalContext {
        exec_repo: &exec_repo,
        excluded_ids: &excluded_ids,
        effective_satisfied: &effective_satisfied,
        incoming: &incoming,
        outgoing: &outgoing,
        cpath: &cpath,
        orig_frontier: &orig_frontier,
        adm_nodes: &adm_nodes,
        dag_node_map: &dag_node_map,
        ej_holds: &ej_holds,
        active_holds: &active_holds,
        active_meters: &active_meters,
        sem_caps: &sem_caps,
    };

    let (eligible, withheld) = rank_ready_nodes(&dag.nodes, &eval_ctx);

    FrontierDetails {
        eligible,
        withheld,
        effective_satisfied,
        tainted,
    }
}

struct NodeEvalContext<'a> {
    exec_repo: &'a str,
    excluded_ids: &'a BTreeSet<String>,
    effective_satisfied: &'a BTreeSet<String>,
    incoming: &'a BTreeMap<String, BTreeSet<String>>,
    outgoing: &'a BTreeMap<String, BTreeSet<String>>,
    cpath: &'a BTreeSet<String>,
    orig_frontier: &'a BTreeMap<String, u64>,
    adm_nodes: &'a BTreeMap<String, &'a AdmissionNode>,
    dag_node_map: &'a BTreeMap<String, &'a DagNode>,
    ej_holds: &'a BTreeMap<String, &'a EjectionHold>,
    active_holds: &'a [ActiveHold],
    active_meters: &'a BTreeMap<String, u64>,
    sem_caps: &'a BTreeMap<String, u64>,
}

fn rank_ready_nodes(
    nodes: &[DagNode],
    ctx: &NodeEvalContext<'_>,
) -> (Vec<FrontierEntry>, Vec<WithheldEntry>) {
    let mut candidates: Vec<(FrontierSortKey, FrontierEntry, Vec<String>)> = Vec::new();
    for node in nodes {
        if !node.is_open_executable() {
            continue;
        }
        let nid = normalize_issue_key(&node.id);
        let nrepo = repo_of_issue(&node.id);
        if !ctx.exec_repo.is_empty() && !nrepo.is_empty() && nrepo != ctx.exec_repo {
            continue;
        }
        if ctx.excluded_ids.contains(&nid) {
            continue;
        }
        if let Some(prereqs) = ctx.incoming.get(&nid)
            && !prereqs.iter().all(|p| ctx.effective_satisfied.contains(p))
        {
            continue;
        }

        let unlocks_count = ctx.outgoing.get(&nid).map_or(0, BTreeSet::len);
        let nholds = resolve_node_holds(&nid, ctx.adm_nodes, ctx.dag_node_map);
        let nmeters = resolve_node_meters(&nid, ctx.adm_nodes, ctx.dag_node_map);
        let dholds = resolve_node_dispatch_holds(&nid, node, ctx.adm_nodes, ctx.ej_holds);

        let reasons = evaluate_admission_reasons(
            &nrepo,
            &nholds,
            &nmeters,
            &dholds,
            ctx.active_holds,
            ctx.active_meters,
            ctx.sem_caps,
        );

        let issue_num = issue_number_of(&node.id).unwrap_or(0);
        let on_critical_path = ctx.cpath.contains(&nid);
        let orig_idx = ctx
            .orig_frontier
            .get(&nid)
            .copied()
            .unwrap_or(UNRANKED_SORT_SENTINEL);
        let sort_key = FrontierSortKey {
            rank: node.rank.unwrap_or(UNRANKED_SORT_SENTINEL),
            orig_idx,
            wave: node.wave,
            not_critical: !on_critical_path,
            neg_unlocks: Reverse(unlocks_count),
            issue_num,
            id: node.id.clone(),
        };
        let entry = FrontierEntry {
            id: node.id.clone(),
            issue_num,
            title: node.title.clone(),
            wave: node.wave,
            rank: node.rank,
            on_critical_path,
            unlocks_count,
            holds: nholds,
            meters: nmeters,
        };
        candidates.push((sort_key, entry, reasons));
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    let mut eligible = Vec::new();
    let mut withheld = Vec::new();
    for (_, entry, reasons) in candidates {
        if reasons.is_empty() {
            eligible.push(entry);
        } else {
            withheld.push(WithheldEntry { entry, reasons });
        }
    }
    (eligible, withheld)
}

/// Rule identifier explaining why a named issue is inadmissible for `claim-next --issue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ClaimViolationRule {
    /// Issue is not present in the concert DAG.
    UnknownIssue,
    /// Issue is already claimed in this or another concert.
    AlreadyClaimed,
    /// Issue carries an active ejection hold.
    EjectionHold,
    /// Issue is already boarded in this or another concert.
    AlreadyBoarded,
    /// Issue is parked with a discovery ticket.
    Parked,
    /// Issue is already marked `done` in the DAG.
    Done,
    /// Issue is an opaque non-dispatchable DAG node.
    Opaque,
    /// Issue is an untrusted non-dispatchable DAG node.
    Untrusted,
    /// Issue belongs to a repository outside the concert's `execution_repo`.
    ExecutionScope,
    /// One or more direct/transitive prerequisites are unsatisfied or held.
    Prerequisites,
    /// Taskalisk dispatch hold (e.g. `status_blocked` or lifecycle violation).
    DispatchHold,
    /// Exclusive `.holds` resource conflicts with an active claim.
    HoldsConflict,
    /// Capacity-limited `.meters` resource lacks available slots.
    MeterCapacity,
    /// Concurrent local or remote CAS contention prevented claiming the issue.
    ClaimContention,
    /// Generic fallback when an issue is absent from the eligible frontier for another reason.
    NotOnFrontier,
}

impl ClaimViolationRule {
    /// Returns the canonical wire rule string matching `claim-next --issue --json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownIssue => "unknown-issue",
            Self::AlreadyClaimed => "already-claimed",
            Self::EjectionHold => "ejection-hold",
            Self::AlreadyBoarded => "already-boarded",
            Self::Parked => "parked",
            Self::Done => "done",
            Self::Opaque => "opaque",
            Self::Untrusted => "untrusted",
            Self::ExecutionScope => "execution-scope",
            Self::Prerequisites => "prerequisites",
            Self::DispatchHold => "dispatch-hold",
            Self::HoldsConflict => "holds-conflict",
            Self::MeterCapacity => "meter-capacity",
            Self::ClaimContention => "claim-contention",
            Self::NotOnFrontier => "not-on-frontier",
        }
    }
}

impl std::fmt::Display for ClaimViolationRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One violated admission rule explaining why `claim-next --issue` refused a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimViolation {
    /// Canonical rule identifier.
    pub rule: ClaimViolationRule,
    /// Human-readable detail naming the conflicting holder, prerequisite, hold, or meter.
    pub detail: String,
}

impl ClaimViolation {
    /// Serializes this [`ClaimViolation`] to wire-compatible JSON (`{"rule": ..., "detail": ...}`).
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("rule".to_owned(), JsonValue::from(self.rule.as_str()));
        map.insert("detail".to_owned(), JsonValue::from(self.detail.as_str()));
        JsonValue::Object(map)
    }
}

/// Read-only snapshot passed to [`explain_inadmissible`].
///
/// `details` must come from [`compute_frontier_details`] for the same inputs: `compute_frontier_details`
/// remains the sole authority on eligibility, and [`explain_inadmissible`] only explains refusals.
#[derive(Debug, Clone, Copy)]
pub struct InadmissibleQuery<'a> {
    /// Concert DAG container.
    pub dag_container: &'a DagContainer,
    /// Current concert state.
    pub state: &'a ConcertState,
    /// Active claims visible across concerts/remotes.
    pub all_claims: &'a [ClaimPayload],
    /// Tasks merged in other concerts.
    pub other_concerts_merged: &'a [String],
    /// Frontier evaluation computed for the same inputs.
    pub details: &'a FrontierDetails,
}

/// Names every rule keeping `canonical_issue` off the eligible frontier, ordered with the most
/// specific rule first (matching `explain_inadmissible_json`).
#[must_use]
pub fn explain_inadmissible(
    query: &InadmissibleQuery<'_>,
    canonical_issue: &str,
) -> Vec<ClaimViolation> {
    let nid = normalize_issue_key(canonical_issue);
    let dag = &query.dag_container.dag;
    let node = dag.nodes.iter().find(|n| normalize_issue_key(&n.id) == nid);

    let mut violations = Vec::new();
    if node.is_none() {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::UnknownIssue,
            detail: format!("{canonical_issue} is not in the concert DAG"),
        });
    }

    let state_ejection_reasons =
        collect_claim_and_state_violations(query, canonical_issue, &nid, &mut violations);

    if let Some(dag_node) = node {
        collect_node_attribute_violations(query, canonical_issue, &nid, dag_node, &mut violations);
    }

    collect_prereq_and_admission_violations(
        query,
        &nid,
        node,
        &state_ejection_reasons,
        &mut violations,
    );

    if violations.is_empty() {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::NotOnFrontier,
            detail: format!("{canonical_issue} is not on the admissible frontier"),
        });
    }
    violations
}

fn collect_claim_and_state_violations(
    query: &InadmissibleQuery<'_>,
    canonical_issue: &str,
    nid: &str,
    violations: &mut Vec<ClaimViolation>,
) -> BTreeSet<String> {
    let mut state_ejection_reasons = BTreeSet::new();

    for claim in query.all_claims {
        if normalize_issue_key(&claim.issue) == nid {
            let holder = if claim.holder.is_empty() {
                "unknown"
            } else {
                claim.holder.as_str()
            };
            let concert = if claim.concert_id.is_empty() {
                "unknown"
            } else {
                claim.concert_id.as_str()
            };
            violations.push(ClaimViolation {
                rule: ClaimViolationRule::AlreadyClaimed,
                detail: format!("claimed by {holder} in concert {concert}"),
            });
        }
    }

    for (key, hold) in &query.state.ejection_holds {
        if normalize_issue_key(key) == nid {
            let reason = if hold.reason.is_empty() {
                "prerequisite ejected"
            } else {
                hold.reason.as_str()
            };
            state_ejection_reasons.insert(format!("dispatch hold: ejection_hold:{reason}"));
            violations.push(ClaimViolation {
                rule: ClaimViolationRule::EjectionHold,
                detail: format!("{key} is held: {reason}"),
            });
        }
    }

    if query
        .state
        .merged_tasks
        .iter()
        .any(|id| normalize_issue_key(id) == nid)
    {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::AlreadyBoarded,
            detail: format!("{canonical_issue} is already boarded in this concert"),
        });
    } else if query
        .other_concerts_merged
        .iter()
        .any(|id| normalize_issue_key(id) == nid)
    {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::AlreadyBoarded,
            detail: format!("{canonical_issue} is already boarded in another concert"),
        });
    }

    for (key, parked) in &query.state.parked_tasks {
        if normalize_issue_key(key) == nid {
            let ticket_id = if parked.ticket_id.is_empty() {
                "unknown"
            } else {
                parked.ticket_id.as_str()
            };
            let reason = if parked.reason.is_empty() {
                "no reason recorded"
            } else {
                parked.reason.as_str()
            };
            violations.push(ClaimViolation {
                rule: ClaimViolationRule::Parked,
                detail: format!("parked by ticket {ticket_id}: {reason}"),
            });
        }
    }

    state_ejection_reasons
}

fn collect_node_attribute_violations(
    query: &InadmissibleQuery<'_>,
    canonical_issue: &str,
    nid: &str,
    node: &DagNode,
    violations: &mut Vec<ClaimViolation>,
) {
    if node.state == "done" {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::Done,
            detail: format!("{canonical_issue} is done in the DAG"),
        });
    }
    if node.opaque {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::Opaque,
            detail: format!("{canonical_issue} is an opaque node"),
        });
    }
    if node.untrusted {
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::Untrusted,
            detail: format!("{canonical_issue} is an untrusted node"),
        });
    }
    let exec_repo = query
        .state
        .execution_repo
        .as_ref()
        .map(RepoSlug::as_str)
        .or(query.dag_container.execution_repo.as_deref())
        .or(query.dag_container.dag.source.repository.as_deref())
        .unwrap_or("");
    if !exec_repo.is_empty() && nid.contains('#') {
        let issue_repo = repo_of_issue(nid);
        if issue_repo != exec_repo.to_ascii_lowercase() {
            violations.push(ClaimViolation {
                rule: ClaimViolationRule::ExecutionScope,
                detail: format!("the concert executes only {exec_repo}"),
            });
        }
    }
}

fn collect_prereq_and_admission_violations(
    query: &InadmissibleQuery<'_>,
    nid: &str,
    node: Option<&DagNode>,
    state_ejection_reasons: &BTreeSet<String>,
    violations: &mut Vec<ClaimViolation>,
) {
    let dag = &query.dag_container.dag;
    let primary = if dag.edges.declared.is_empty() {
        &dag.edges.reduced
    } else {
        &dag.edges.declared
    };
    let mut unsatisfied = BTreeSet::new();
    for edge in primary.iter().chain(dag.edges.reduced.iter()) {
        if normalize_issue_key(&edge.to) == nid
            && !query
                .details
                .effective_satisfied
                .contains(&normalize_issue_key(&edge.from))
        {
            unsatisfied.insert(edge.from.clone());
        }
    }
    if !unsatisfied.is_empty() {
        let list: Vec<&str> = unsatisfied.iter().map(String::as_str).collect();
        violations.push(ClaimViolation {
            rule: ClaimViolationRule::Prerequisites,
            detail: format!("unsatisfied or held prerequisite(s): {}", list.join(", ")),
        });
    }

    // Evaluate dispatch holds and resource reservations directly for the named node so
    // non-ready tasks (e.g. blocked by unmet prerequisites) still report every blocker
    // while keeping `details.withheld` ready-only.
    let mut reasons = Vec::new();
    let mut seen_reasons = BTreeSet::new();
    if let Some(dag_node) = node {
        for reason in evaluate_direct_node_admission_reasons(query, nid, dag_node) {
            if seen_reasons.insert(reason.clone()) {
                reasons.push(reason);
            }
        }
    }
    for withheld in &query.details.withheld {
        if normalize_issue_key(&withheld.entry.id) != nid {
            continue;
        }
        for reason in &withheld.reasons {
            if seen_reasons.insert(reason.clone()) {
                reasons.push(reason.clone());
            }
        }
    }

    for reason in reasons {
        if state_ejection_reasons.contains(&reason) {
            continue;
        }
        let rule = classify_admission_reason(&reason);
        violations.push(ClaimViolation {
            rule,
            detail: reason,
        });
    }
}

fn evaluate_direct_node_admission_reasons(
    query: &InadmissibleQuery<'_>,
    nid: &str,
    node: &DagNode,
) -> Vec<String> {
    let dag = &query.dag_container.dag;
    let adm_nodes: BTreeMap<String, &AdmissionNode> =
        query.dag_container.admission.as_ref().map_or_default(|a| {
            a.nodes
                .iter()
                .map(|(k, v)| (normalize_issue_key(k), v))
                .collect()
        });
    let dag_node_map: BTreeMap<String, &DagNode> = dag
        .nodes
        .iter()
        .map(|n| (normalize_issue_key(&n.id), n))
        .collect();
    let ej_holds: BTreeMap<String, &EjectionHold> = query
        .state
        .ejection_holds
        .iter()
        .map(|(k, v)| (normalize_issue_key(k), v))
        .collect();
    let other_claims: Vec<ClaimPayload> = query
        .all_claims
        .iter()
        .filter(|c| normalize_issue_key(&c.issue) != nid)
        .cloned()
        .collect();

    let sem_caps = merge_sem_capacities(query.dag_container, Some(&query.state.sem_capacities));
    let (active_holds, active_meters) =
        collect_active_reservations(&other_claims, &adm_nodes, &dag_node_map);

    let nrepo = repo_of_issue(&node.id);
    let nholds = resolve_node_holds(nid, &adm_nodes, &dag_node_map);
    let nmeters = resolve_node_meters(nid, &adm_nodes, &dag_node_map);
    let dholds = resolve_node_dispatch_holds(nid, node, &adm_nodes, &ej_holds);

    evaluate_admission_reasons(
        &nrepo,
        &nholds,
        &nmeters,
        &dholds,
        &active_holds,
        &active_meters,
        &sem_caps,
    )
}

fn classify_admission_reason(reason: &str) -> ClaimViolationRule {
    if reason.starts_with("dispatch hold: ") {
        ClaimViolationRule::DispatchHold
    } else if reason.starts_with("holds conflict: ") {
        ClaimViolationRule::HoldsConflict
    } else {
        ClaimViolationRule::MeterCapacity
    }
}

/// Checks whether all direct (and therefore transitive) prerequisites of `canonical_issue` are
/// satisfied and free of ejection holds.
pub fn check_prereqs_satisfied(
    dag_container: &DagContainer,
    ctx: &FrontierContext<'_>,
    canonical_issue: &str,
) -> PrereqCheck {
    let details = compute_frontier_details(dag_container, ctx, &[], &[]);
    let tnorm = normalize_issue_key(canonical_issue);

    let mut prereqs = BTreeMap::new();
    let primary = if dag_container.dag.edges.declared.is_empty() {
        &dag_container.dag.edges.reduced
    } else {
        &dag_container.dag.edges.declared
    };
    for edge in primary.iter().chain(dag_container.dag.edges.reduced.iter()) {
        if normalize_issue_key(&edge.to) == tnorm {
            prereqs
                .entry(normalize_issue_key(&edge.from))
                .or_insert_with(|| edge.from.clone());
        }
    }

    let mut unsatisfied: Vec<String> = prereqs
        .into_iter()
        .filter(|(norm_p, _)| !details.effective_satisfied.contains(norm_p))
        .map(|(_, orig)| orig)
        .collect();
    unsatisfied.sort();

    PrereqCheck {
        ok: unsatisfied.is_empty(),
        unsatisfied,
    }
}

/// Checks whether boarding `canonical_issue` onto `active_train_issues` violates the anti-chain
/// wave-boundary invariant (any direct or transitive prerequisite of `canonical_issue` is already
/// boarded on `active_train`).
///
/// Uses cycle-safe iterative BFS over incoming DAG edges so cyclic graphs terminate cleanly and
/// deep chains never overflow the stack. Returns sorted, deduplicated canonical issue IDs of the
/// blocking prerequisites currently boarded on `active_train`.
pub fn find_wave_boundary_blockers(
    dag_container: &DagContainer,
    active_train_issues: &[TrainIssueRecord],
    canonical_issue: &str,
) -> Vec<String> {
    if active_train_issues.is_empty() {
        return Vec::new();
    }
    let edges = dag_container.dag.all_normalized_edges();
    let (_, incoming) = build_adjacency(&edges);
    let target_norm = normalize_issue_key(canonical_issue);

    let mut prereqs_norm = bfs_reachable(std::slice::from_ref(&target_norm), &incoming);
    prereqs_norm.remove(&target_norm);

    let mut blockers = BTreeSet::new();
    for record in active_train_issues {
        if prereqs_norm.contains(&normalize_issue_key(&record.issue)) {
            blockers.insert(record.issue.clone());
        }
    }
    blockers.into_iter().collect()
}

/// Computes all transitively reachable downstream descendants of `root_issue` iteratively,
/// partitioned into `impacted_merged` and `impacted_claimed`.
pub fn compute_impacted_downstream(
    dag_container: &DagContainer,
    merged_tasks: &[String],
    claims: &[ClaimPayload],
    root_issue: &str,
) -> DownstreamImpact {
    let edges = dag_container.dag.all_normalized_edges();
    let (outgoing, _) = build_adjacency(&edges);
    let canon_map: BTreeMap<String, String> = dag_container
        .dag
        .nodes
        .iter()
        .map(|n| (normalize_issue_key(&n.id), n.id.clone()))
        .collect();

    let root_norm = normalize_issue_key(root_issue);
    let desc_norm = bfs_reachable(&[root_norm], &outgoing);

    let all_descendants: Vec<String> = desc_norm
        .iter()
        .map(|norm| canon_map.get(norm).cloned().unwrap_or_else(|| norm.clone()))
        .collect();

    let merged_norm: BTreeSet<String> = merged_tasks
        .iter()
        .map(|s| normalize_issue_key(s))
        .collect();
    let claimed_norm: BTreeSet<String> = claims
        .iter()
        .map(|c| normalize_issue_key(&c.issue))
        .collect();

    let mut impacted_merged = Vec::new();
    let mut impacted_claimed = Vec::new();
    let mut impacted_set = BTreeSet::new();

    for desc in &all_descendants {
        let norm = normalize_issue_key(desc);
        let is_m = merged_norm.contains(&norm);
        let is_c = claimed_norm.contains(&norm);
        if is_m {
            impacted_merged.push(desc.clone());
            impacted_set.insert(desc.clone());
        }
        if is_c {
            impacted_claimed.push(desc.clone());
            impacted_set.insert(desc.clone());
        }
    }

    DownstreamImpact {
        all_descendants,
        impacted_merged,
        impacted_claimed,
        impacted: impacted_set.into_iter().collect(),
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FrontierSortKey {
    rank: u64,
    orig_idx: u64,
    wave: u64,
    not_critical: bool,
    neg_unlocks: Reverse<usize>,
    issue_num: u64,
    id: String,
}

struct ActiveHold {
    issue: String,
    repo: String,
    key: String,
}

fn merge_sem_capacities(
    dag_container: &DagContainer,
    state_caps: Option<&BTreeMap<String, u64>>,
) -> BTreeMap<String, u64> {
    let mut sem_caps = dag_container
        .admission
        .as_ref()
        .map_or_default(|a| a.sem_capacities.clone());
    if let Some(caps) = state_caps {
        for (k, &v) in caps {
            sem_caps.insert(k.clone(), v);
        }
    }
    sem_caps
}

fn build_adjacency(
    edges: &[(String, String)],
) -> (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<String, BTreeSet<String>>,
) {
    let mut outgoing: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut incoming: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, to) in edges {
        outgoing.entry(from.clone()).or_default().insert(to.clone());
        incoming.entry(to.clone()).or_default().insert(from.clone());
    }
    (outgoing, incoming)
}

fn bfs_reachable(
    seeds: &[String],
    outgoing: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::new();
    for seed in seeds {
        if let Some(neighbors) = outgoing.get(seed) {
            for next in neighbors {
                if seen.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }
    while let Some(curr) = queue.pop_front() {
        if let Some(neighbors) = outgoing.get(&curr) {
            for next in neighbors {
                if seen.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }
    seen
}

fn compute_transitive_satisfaction(
    nodes: &[DagNode],
    outgoing: &BTreeMap<String, BTreeSet<String>>,
    merged: &BTreeSet<String>,
    parked: &BTreeSet<String>,
    ej_holds: &BTreeMap<String, &EjectionHold>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut done_in_dag = BTreeSet::new();
    let mut all_node_ids = BTreeSet::new();
    for node in nodes {
        let nid = normalize_issue_key(&node.id);
        if node.state == "done" {
            done_in_dag.insert(nid.clone());
        }
        all_node_ids.insert(nid);
    }

    let mut base_sat = BTreeSet::new();
    for id in done_in_dag.iter().chain(merged.iter()) {
        if !parked.contains(id) && !ej_holds.contains_key(id) {
            base_sat.insert(id.clone());
        }
    }

    let mut unsat_seeds: BTreeSet<String> = BTreeSet::new();
    for id in &all_node_ids {
        if !base_sat.contains(id) {
            unsat_seeds.insert(id.clone());
        }
    }
    unsat_seeds.extend(parked.iter().cloned());
    unsat_seeds.extend(ej_holds.keys().cloned());

    let seed_vec: Vec<String> = unsat_seeds.iter().cloned().collect();
    let mut tainted = unsat_seeds;
    tainted.extend(bfs_reachable(&seed_vec, outgoing));

    let effective_satisfied = base_sat
        .into_iter()
        .filter(|id| !tainted.contains(id))
        .collect();

    (effective_satisfied, tainted)
}

fn resolve_node_holds(
    nid: &str,
    adm_nodes: &BTreeMap<String, &AdmissionNode>,
    dag_node_map: &BTreeMap<String, &DagNode>,
) -> Vec<String> {
    if let Some(adm) = adm_nodes.get(nid) {
        return adm.holds.clone();
    }
    dag_node_map.get(nid).map_or_default(|n| n.holds.clone())
}

fn resolve_node_meters(
    nid: &str,
    adm_nodes: &BTreeMap<String, &AdmissionNode>,
    dag_node_map: &BTreeMap<String, &DagNode>,
) -> Vec<MeterRequest> {
    if let Some(adm) = adm_nodes.get(nid) {
        return adm.meters.clone();
    }
    dag_node_map.get(nid).map_or_default(|n| n.meters.clone())
}

fn resolve_node_dispatch_holds(
    nid: &str,
    node: &DagNode,
    adm_nodes: &BTreeMap<String, &AdmissionNode>,
    ej_holds: &BTreeMap<String, &EjectionHold>,
) -> Vec<String> {
    let mut tags = BTreeSet::new();
    let eff_status = adm_nodes
        .get(nid)
        .map_or(node.status.as_str(), |a| a.status.as_str());
    if let Some(adm) = adm_nodes.get(nid) {
        for tag in &adm.dispatch_holds {
            tags.insert(tag.clone());
        }
    }
    if eff_status == "blocked" {
        tags.insert("status_blocked".to_owned());
    }
    for tag in &node.dispatch_holds {
        tags.insert(tag.clone());
    }
    if let Some(eh) = ej_holds.get(nid) {
        let reason = if eh.reason.is_empty() {
            "prerequisite ejected"
        } else {
            eh.reason.as_str()
        };
        tags.insert(format!("ejection_hold:{reason}"));
    }
    tags.into_iter().collect()
}

fn collect_active_reservations(
    claims: &[ClaimPayload],
    adm_nodes: &BTreeMap<String, &AdmissionNode>,
    dag_node_map: &BTreeMap<String, &DagNode>,
) -> (Vec<ActiveHold>, BTreeMap<String, u64>) {
    let mut active_holds = Vec::new();
    let mut active_meters: BTreeMap<String, u64> = BTreeMap::new();

    for claim in claims {
        let cid = normalize_issue_key(&claim.issue);
        let crepo = repo_of_issue(&claim.issue);

        let mut union_holds = BTreeSet::new();
        for h in &claim.holds {
            union_holds.insert(h.clone());
        }
        for h in resolve_node_holds(&cid, adm_nodes, dag_node_map) {
            union_holds.insert(h);
        }
        for key in union_holds {
            active_holds.push(ActiveHold {
                issue: claim.issue.clone(),
                repo: crepo.clone(),
                key,
            });
        }

        let mut snap_m: BTreeMap<String, u64> = BTreeMap::new();
        for m in &claim.meters {
            let e = snap_m.entry(m.name.clone()).or_insert(0);
            *e = e.saturating_add(m.slots);
        }
        let mut curr_m: BTreeMap<String, u64> = BTreeMap::new();
        for m in resolve_node_meters(&cid, adm_nodes, dag_node_map) {
            let e = curr_m.entry(m.name).or_insert(0);
            *e = e.saturating_add(m.slots);
        }
        let mut all_names = BTreeSet::new();
        all_names.extend(snap_m.keys().cloned());
        all_names.extend(curr_m.keys().cloned());
        for name in all_names {
            let s = snap_m.get(&name).copied().unwrap_or(0);
            let r = curr_m.get(&name).copied().unwrap_or(0);
            let eff = s.max(r);
            let total = active_meters.entry(name).or_insert(0);
            *total = total.saturating_add(eff);
        }
    }

    (active_holds, active_meters)
}

fn evaluate_admission_reasons(
    nrepo: &str,
    nholds: &[String],
    nmeters: &[MeterRequest],
    dholds: &[String],
    active_holds: &[ActiveHold],
    active_meters: &BTreeMap<String, u64>,
    sem_caps: &BTreeMap<String, u64>,
) -> Vec<String> {
    let mut reasons = Vec::new();
    for dh in dholds {
        reasons.push(format!("dispatch hold: {dh}"));
    }

    let mut hold_conflicts_set = BTreeSet::new();
    for hk in nholds {
        for ah in active_holds {
            if hold_conflicts(nrepo, hk, &ah.repo, &ah.key) {
                hold_conflicts_set.insert(format!(
                    "holds conflict: {hk} overlaps {} held by {}",
                    ah.key, ah.issue
                ));
            }
        }
    }
    reasons.extend(hold_conflicts_set);

    let mut meter_conflicts_set = BTreeSet::new();
    for m in nmeters {
        let cap = sem_caps.get(&m.name).copied().unwrap_or(1);
        let used = active_meters.get(&m.name).copied().unwrap_or(0);
        if used.saturating_add(m.slots) > cap {
            meter_conflicts_set.insert(format!(
                "meter {} capacity exceeded (used {used} + need {} > capacity {cap})",
                m.name, m.slots
            ));
        }
    }
    reasons.extend(meter_conflicts_set);

    reasons
}
