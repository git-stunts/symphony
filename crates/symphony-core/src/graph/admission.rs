//! Taskalisk plan admission ingestion, execution repository scoping, and DAG container construction.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{CoreError, DomainError, UsageError};
use crate::json::{JsonValue, parse_ndjson};
use crate::metadata::SCHEMA_VERSION;
use crate::model::identifiers::{normalize_issue_key, repo_of_issue};
use crate::model::{
    AdmissionNode, ConcertId, DagAdmission, DagContainer, RepoSlug, TaskaliskDag, normalize_meters,
};
use crate::sha256::sha256_text_line;

/// Policy controlling whether a saved `dag.json` lacking plan admission metadata is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionPolicy {
    /// Fail closed unless plan admission or complete inline metadata is present.
    Strict,
    /// Explicitly allow an unadmitted saved DAG (`--allow-unadmitted-dag`).
    AllowUnadmitted,
}

/// Enforces single-repository execution scope at `init` and `refresh-dag`.
///
/// External prerequisites from other repositories remain valid DAG inputs, while multi-repo DAGs
/// with no declared execution repository fail closed with [`UsageError::AmbiguousExecutionScope`].
///
/// # Errors
///
/// - Returns [`UsageError::InvalidRepoSlug`] if `dag.source.repository` is malformed.
/// - Returns [`UsageError::ExecutionScopeMismatch`] if `explicit_repo` conflicts with
///   `dag.source.repository`.
/// - Returns [`UsageError::AmbiguousExecutionScope`] if multiple repositories appear in the DAG
///   with no explicit, source, or existing execution repository.
/// - Returns [`DomainError::ExecutionRepoChanged`] if `existing_repo` is set and the resolved
///   execution repository differs.
pub fn resolve_execution_repo(
    dag: &TaskaliskDag,
    explicit_repo: Option<&RepoSlug>,
    existing_repo: Option<&RepoSlug>,
) -> Result<Option<RepoSlug>, CoreError> {
    let dag_source_repo = match &dag.source.repository {
        Some(raw) if !raw.is_empty() => Some(RepoSlug::parse(raw)?),
        _ => None,
    };

    if let (Some(explicit), Some(src)) = (explicit_repo, &dag_source_repo)
        && !explicit.eq_ignore_case(src)
    {
        return Err(UsageError::ExecutionScopeMismatch {
            explicit_repo: explicit.as_str().to_owned(),
            dag_source_repo: src.as_str().to_owned(),
        }
        .into());
    }

    let chosen = if let Some(explicit) = explicit_repo {
        Some(explicit.clone())
    } else if let Some(src) = dag_source_repo {
        Some(src)
    } else if let Some(existing) = existing_repo {
        Some(existing.clone())
    } else {
        infer_single_repo_from_nodes(dag)?
    };

    if let (Some(existing), Some(resolved)) = (existing_repo, &chosen) {
        if !existing.eq_ignore_case(resolved) {
            return Err(DomainError::ExecutionRepoChanged {
                incoming_repo: resolved.as_str().to_owned(),
                existing_repo: existing.as_str().to_owned(),
            }
            .into());
        }
        return Ok(Some(existing.clone()));
    }

    Ok(chosen)
}

fn infer_single_repo_from_nodes(dag: &TaskaliskDag) -> Result<Option<RepoSlug>, UsageError> {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for node in &dag.nodes {
        if let Some((repo_part, _)) = node.id.split_once('#') {
            let norm = repo_part.to_ascii_lowercase();
            seen.entry(norm).or_insert_with(|| repo_part.to_owned());
        }
    }
    let mut repos: Vec<String> = seen.into_values().collect();
    repos.sort();
    match repos.len() {
        0 => Ok(None),
        1 => match repos.into_iter().next() {
            Some(only) => RepoSlug::parse(&only).map(Some),
            None => Ok(None),
        },
        _ => Err(UsageError::AmbiguousExecutionScope {
            repositories: repos,
        }),
    }
}

/// Extracts and verifies Taskalisk admission metadata (`holds`, `meters`, `status`, lifecycle
/// dispatch holds, and unknown semaphore defaults) from a Taskalisk plan NDJSON stream or Parley
/// receipt.
///
/// # Errors
///
/// - Returns [`UsageError::InvalidJson`] if `plan_ndjson` is malformed NDJSON.
/// - Returns [`DomainError::InvalidPlanAdmission`] if `taskalisk.plan` is missing, `ok != true`,
///   `artifact_hash` is missing or mismatched, or any open executable node in `execution_repo`
///   lacks admission metadata.
pub fn extract_plan_admission(
    plan_ndjson: &str,
    dag: &TaskaliskDag,
    sem_caps: &BTreeMap<String, u64>,
    execution_repo: Option<&RepoSlug>,
) -> Result<DagAdmission, CoreError> {
    let records = parse_ndjson(plan_ndjson)?;

    let plan = records
        .iter()
        .find(|rec| schema_id(rec) == Some("taskalisk.plan"))
        .ok_or_else(|| DomainError::InvalidPlanAdmission {
            reason: "plan stream is missing a taskalisk.plan record".to_owned(),
        })?;

    let ok_val = plan.get("ok").and_then(JsonValue::as_bool);
    if ok_val != Some(true) {
        let error_codes = plan
            .get("error_codes")
            .and_then(JsonValue::as_array)
            .map_or_default(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            });
        let ok_display = plan
            .get("ok")
            .map_or_else(|| "null".to_owned(), JsonValue::to_compact_string);
        return Err(DomainError::InvalidPlanAdmission {
            reason: format!("taskalisk.plan is not ok (ok={ok_display}, errors={error_codes})"),
        }
        .into());
    }

    let dag_hash = dag.artifact_hash.as_deref().unwrap_or("");
    let plan_hash = plan
        .get("artifact_hash")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    if dag_hash.is_empty() || plan_hash.is_empty() {
        return Err(DomainError::InvalidPlanAdmission {
            reason: "both dag.json and plan stream must provide a non-empty artifact_hash for admission parity".to_owned(),
        }
        .into());
    }
    if dag_hash != plan_hash {
        return Err(DomainError::InvalidPlanAdmission {
            reason: format!(
                "plan artifact_hash ({plan_hash}) does not match dag.json artifact_hash ({dag_hash})"
            ),
        }
        .into());
    }

    let mut nodes = collect_plan_nodes(&records)?;
    apply_lifecycle_holds(&records, &mut nodes);
    let unknown_semaphores = apply_batch_holds_and_semaphores(&records, &mut nodes);

    let missing = find_missing_open_nodes(dag, execution_repo, &nodes);
    if !missing.is_empty() {
        return Err(DomainError::InvalidPlanAdmission {
            reason: format!(
                "plan stream is missing admission metadata for open executable node(s): {}",
                missing.join(", ")
            ),
        }
        .into());
    }

    let mut merged_caps = BTreeMap::new();
    for name in &unknown_semaphores {
        merged_caps.insert(name.clone(), 1u64);
    }
    for (k, &v) in sem_caps {
        merged_caps.insert(k.clone(), v);
    }

    Ok(DagAdmission {
        complete: true,
        source: "taskalisk-plan".to_owned(),
        artifact_hash: Some(plan_hash.to_owned()),
        reason: None,
        unadmitted_override: None,
        sem_capacities: merged_caps,
        unknown_semaphores,
        nodes,
    })
}

/// Builds admission metadata when only a saved `dag.json` is supplied (without `--plan-file`).
pub fn build_admission_from_dag_only(
    dag: &TaskaliskDag,
    sem_caps: &BTreeMap<String, u64>,
    policy: AdmissionPolicy,
) -> DagAdmission {
    if let Some(embedded) = &dag.embedded_admission
        && embedded.complete
    {
        let mut out = embedded.clone();
        for (k, &v) in sem_caps {
            out.sem_capacities.insert(k.clone(), v);
        }
        return out;
    }

    let mut inline_map = BTreeMap::new();
    let mut open_nodes = Vec::new();
    for node in &dag.nodes {
        if node.is_open_executable() {
            open_nodes.push(node);
        }
        let mut dholds = BTreeSet::new();
        if node.status == "blocked" {
            dholds.insert("status_blocked".to_owned());
        }
        for tag in &node.dispatch_holds {
            dholds.insert(tag.clone());
        }
        let status = if node.status.is_empty() {
            "open".to_owned()
        } else {
            node.status.clone()
        };
        inline_map.insert(
            normalize_issue_key(&node.id),
            AdmissionNode {
                id: node.id.clone(),
                status,
                holds: node.holds.clone(),
                meters: node.meters.clone(),
                dispatch_holds: dholds.into_iter().collect(),
            },
        );
    }

    if open_nodes.is_empty() {
        return DagAdmission {
            complete: true,
            source: "empty-dag".to_owned(),
            artifact_hash: None,
            reason: None,
            unadmitted_override: None,
            sem_capacities: sem_caps.clone(),
            unknown_semaphores: Vec::new(),
            nodes: inline_map,
        };
    }

    if open_nodes.iter().all(|n| n.has_inline_admission_fields) {
        return DagAdmission {
            complete: true,
            source: "inline-dag".to_owned(),
            artifact_hash: None,
            reason: None,
            unadmitted_override: None,
            sem_capacities: sem_caps.clone(),
            unknown_semaphores: Vec::new(),
            nodes: inline_map,
        };
    }

    if policy == AdmissionPolicy::AllowUnadmitted {
        return DagAdmission {
            complete: true,
            source: "unadmitted-override".to_owned(),
            artifact_hash: None,
            reason: None,
            unadmitted_override: Some(true),
            sem_capacities: sem_caps.clone(),
            unknown_semaphores: Vec::new(),
            nodes: inline_map,
        };
    }

    DagAdmission {
        complete: false,
        source: "dag-only".to_owned(),
        artifact_hash: None,
        reason: Some(
            "saved dag.json omits Taskalisk plan admission metadata (holds, meters, lifecycle dispatch holds); pass --plan-file <plan.jsonl|receipt.jsonl> or --allow-unadmitted-dag".to_owned(),
        ),
        unadmitted_override: None,
        sem_capacities: sem_caps.clone(),
        unknown_semaphores: Vec::new(),
        nodes: inline_map,
    }
}

/// Parameters for constructing a `schema_version: 2` [`DagContainer`].
#[derive(Debug, Clone)]
pub struct DagContainerSpec<'a> {
    /// Concert identifier.
    pub concert_id: &'a ConcertId,
    /// Optional roadmap issue reference.
    pub roadmap: Option<&'a str>,
    /// Ingestion source tag (`taskalisk`, `dag-file`, `dag-file+plan`).
    pub source_kind: &'a str,
    /// Optional Parley receipt path.
    pub receipt: Option<&'a str>,
    /// Execution repository scope (`owner/repo`), when declared.
    pub execution_repo: Option<&'a RepoSlug>,
    /// Capture timestamp (UTC ISO-8601).
    pub captured_at: &'a str,
}

/// Builds a `schema_version: 2` [`DagContainer`] with canonical `dag_sha256` matching Bash
/// `build_dag_container_json`.
pub fn build_dag_container(
    spec: &DagContainerSpec<'_>,
    dag: TaskaliskDag,
    admission: DagAdmission,
) -> DagContainer {
    let canonical_dag = dag.raw_json.to_compact_string();
    let dag_sha256 = sha256_text_line(&canonical_dag);
    DagContainer {
        schema_version: SCHEMA_VERSION,
        concert_id: spec.concert_id.as_str().to_owned(),
        roadmap: spec.roadmap.filter(|s| !s.is_empty()).map(str::to_owned),
        execution_repo: spec.execution_repo.map(|r| r.as_str().to_owned()),
        captured_at: spec.captured_at.to_owned(),
        source: spec.source_kind.to_owned(),
        dag_sha256,
        receipt: spec.receipt.filter(|s| !s.is_empty()).map(str::to_owned),
        admission: Some(admission),
        dag,
    }
}

fn schema_id(rec: &JsonValue) -> Option<&str> {
    rec.get("_schema")
        .and_then(|s| s.get("id"))
        .and_then(JsonValue::as_str)
}

fn collect_plan_nodes(
    records: &[JsonValue],
) -> Result<BTreeMap<String, AdmissionNode>, UsageError> {
    let mut nodes = BTreeMap::new();
    for rec in records {
        if !matches!(
            schema_id(rec),
            Some("taskalisk.frontier_node" | "taskalisk.node")
        ) {
            continue;
        }
        let Some(id) = rec.get("id").and_then(JsonValue::as_str) else {
            continue;
        };
        let status = rec
            .get("status")
            .and_then(JsonValue::as_str)
            .unwrap_or("open")
            .to_owned();
        let holds = parse_plan_holds(rec.get("holds"), id)?;
        let meters = normalize_meters(rec.get("meters"))?;
        let dispatch_holds = if status == "blocked" {
            vec!["status_blocked".to_owned()]
        } else {
            Vec::new()
        };
        nodes.insert(
            normalize_issue_key(id),
            AdmissionNode {
                id: id.to_owned(),
                status,
                holds,
                meters,
                dispatch_holds,
            },
        );
    }
    Ok(nodes)
}

fn parse_plan_holds(value: Option<&JsonValue>, node_id: &str) -> Result<Vec<String>, UsageError> {
    match value {
        None | Some(JsonValue::Null) => Ok(Vec::new()),
        Some(JsonValue::Array(arr)) => arr
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| UsageError::InvalidPayload {
                        detail: format!("plan node '{node_id}' holds must contain only strings"),
                    })
            })
            .collect(),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: format!("plan node '{node_id}' holds must be an array of strings"),
        }),
    }
}

fn apply_lifecycle_holds(records: &[JsonValue], nodes: &mut BTreeMap<String, AdmissionNode>) {
    for rec in records {
        if schema_id(rec) != Some("taskalisk.lifecycle_finding") {
            continue;
        }
        if rec.get("withhold_dispatch").and_then(JsonValue::as_bool) != Some(true) {
            continue;
        }
        let Some(subject) = rec.get("subject").and_then(JsonValue::as_str) else {
            continue;
        };
        let rule = rec
            .get("rule")
            .and_then(JsonValue::as_str)
            .unwrap_or("unknown");
        let classification = rec
            .get("classification")
            .and_then(JsonValue::as_str)
            .unwrap_or("hold");
        let tag = format!("lifecycle:{rule}:{classification}");
        let key = normalize_issue_key(subject);
        let entry = nodes.entry(key).or_insert_with(|| AdmissionNode {
            id: subject.to_owned(),
            status: "open".to_owned(),
            holds: Vec::new(),
            meters: Vec::new(),
            dispatch_holds: Vec::new(),
        });
        insert_unique_sorted(&mut entry.dispatch_holds, tag);
    }
}

fn apply_batch_holds_and_semaphores(
    records: &[JsonValue],
    nodes: &mut BTreeMap<String, AdmissionNode>,
) -> Vec<String> {
    let Some(batch) = records
        .iter()
        .find(|rec| schema_id(rec) == Some("taskalisk.batch"))
    else {
        return Vec::new();
    };

    if let Some(skipped) = batch.get("skipped").and_then(JsonValue::as_array) {
        for item in skipped {
            let reason = item.get("reason").and_then(JsonValue::as_str).unwrap_or("");
            if !is_static_batch_hold(reason) {
                continue;
            }
            let Some(id) = item.get("id").and_then(JsonValue::as_str) else {
                continue;
            };
            let key = normalize_issue_key(id);
            let entry = nodes.entry(key).or_insert_with(|| AdmissionNode {
                id: id.to_owned(),
                status: "open".to_owned(),
                holds: Vec::new(),
                meters: Vec::new(),
                dispatch_holds: Vec::new(),
            });
            insert_unique_sorted(&mut entry.dispatch_holds, format!("batch_hold:{reason}"));
        }
    }

    batch
        .get("semaphores_with_unknown_capacity_treated_as_1")
        .and_then(JsonValue::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(str::to_owned)
                .collect()
        })
}

fn is_static_batch_hold(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    let is_hold = lower.contains("blocked")
        || lower.contains("lifecycle")
        || lower.contains("withhold")
        || lower.contains("deferred")
        || lower.contains("dispatch_hold")
        || lower.contains("dispatch hold");
    let is_dynamic_resource = lower.contains("holds conflict")
        || lower.contains("hold conflict")
        || lower.contains("semaphore")
        || lower.contains("meter")
        || lower.contains("conflicts with");
    is_hold && !is_dynamic_resource
}

fn find_missing_open_nodes(
    dag: &TaskaliskDag,
    execution_repo: Option<&RepoSlug>,
    admitted: &BTreeMap<String, AdmissionNode>,
) -> Vec<String> {
    let exec_norm = execution_repo.map_or("", RepoSlug::normalized);
    let mut missing = Vec::new();
    for node in &dag.nodes {
        if !node.is_open_executable() {
            continue;
        }
        let nrepo = repo_of_issue(&node.id);
        if !exec_norm.is_empty() && !nrepo.is_empty() && nrepo != exec_norm {
            continue;
        }
        if !admitted.contains_key(&normalize_issue_key(&node.id)) {
            missing.push(node.id.clone());
        }
    }
    missing
}

fn insert_unique_sorted(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
        list.sort();
    }
}
