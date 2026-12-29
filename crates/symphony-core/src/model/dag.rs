//! Taskalisk DAG document, admission metadata, and `refs/symphony/concerts/<cid>/dag` container.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::UsageError;
use crate::json::{JsonObject, JsonValue, parse_json};
use crate::metadata::SCHEMA_VERSION;
use crate::model::claim::{MeterRequest, normalize_meters};
use crate::model::identifiers::normalize_issue_key;
use crate::model::state::{
    opt_bool, opt_non_empty_str, opt_str, opt_str_vec, opt_u64, parse_u64_map, req_object,
    str_vec_to_json, u64_map_to_json,
};

/// A directed dependency edge (`from` must complete before `to`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DagEdge {
    /// Prerequisite issue identifier.
    pub from: String,
    /// Dependent issue identifier.
    pub to: String,
}

impl DagEdge {
    /// Decodes a [`DagEdge`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidDag`] if `from` or `to` is missing or non-string.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = value.as_object().ok_or_else(|| UsageError::InvalidDag {
            detail: "edge entry must be a JSON object".to_owned(),
        })?;
        let from =
            obj.get("from")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| UsageError::InvalidDag {
                    detail: "edge missing string 'from'".to_owned(),
                })?;
        let to =
            obj.get("to")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| UsageError::InvalidDag {
                    detail: "edge missing string 'to'".to_owned(),
                })?;
        Ok(Self {
            from: from.to_owned(),
            to: to.to_owned(),
        })
    }

    /// Serializes this [`DagEdge`] to JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("from".to_owned(), JsonValue::from(self.from.as_str()));
        map.insert("to".to_owned(), JsonValue::from(self.to.as_str()));
        JsonValue::Object(map)
    }
}

/// Edge collections in a Taskalisk DAG (`declared` and `reduced`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DagEdges {
    /// Declared dependency edges.
    pub declared: Vec<DagEdge>,
    /// Transitively reduced dependency edges.
    pub reduced: Vec<DagEdge>,
}

/// Source metadata in a Taskalisk DAG.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DagSource {
    /// Target repository slug (`owner/repo`), when specified.
    pub repository: Option<String>,
    /// Root roadmap issue selectors.
    pub roots: Vec<String>,
}

/// A node in a Taskalisk DAG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagNode {
    /// Issue identifier (e.g. `owner/repo#42`).
    pub id: String,
    /// Human-readable issue title.
    pub title: String,
    /// Optional issue URL.
    pub url: Option<String>,
    /// DAG execution state (e.g. `open`, `blocked`, `done`).
    pub state: String,
    /// Lifecycle status (e.g. `open`, `blocked`).
    pub status: String,
    /// Topological wave index.
    pub wave: u64,
    /// Frontier rank when assigned.
    pub rank: Option<u64>,
    /// Optional milestone label.
    pub milestone: Option<String>,
    /// Whether this node is opaque and non-dispatchable.
    pub opaque: bool,
    /// Whether this node is untrusted and non-dispatchable.
    pub untrusted: bool,
    /// Whether the raw node explicitly carried inline admission keys (`holds`, `meters`,
    /// `dispatch_hold`, or `dispatch_holds`).
    pub has_inline_admission_fields: bool,
    /// Optional inline `.holds` list.
    pub holds: Vec<String>,
    /// Optional inline `.meters` list.
    pub meters: Vec<MeterRequest>,
    /// Optional inline single `dispatch_hold` string/bool normalized into tags.
    pub dispatch_holds: Vec<String>,
}

impl DagNode {
    /// Decodes a [`DagNode`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidDag`] if the node is not an object or lacks a non-empty `id`.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = value.as_object().ok_or_else(|| UsageError::InvalidDag {
            detail: "node entry must be a JSON object".to_owned(),
        })?;
        let id = obj
            .get("id")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| UsageError::InvalidDag {
                detail: "expected object with .nodes array (non-empty .id) and .edges.{declared|reduced} array".to_owned(),
            })?;

        let has_inline_admission_fields = obj.contains_key("holds")
            || obj.contains_key("meters")
            || obj.contains_key("dispatch_hold")
            || obj.contains_key("dispatch_holds");

        let holds = opt_str_vec(obj, "holds")?;
        let meters = normalize_meters(obj.get("meters"))?;
        let mut dispatch_holds = Vec::new();
        if let Some(dh) = obj.get("dispatch_hold") {
            match dh {
                JsonValue::Null | JsonValue::Bool(false) => {}
                JsonValue::String(s) => dispatch_holds.push(s.clone()),
                _ => dispatch_holds.push("dispatch_hold".to_owned()),
            }
        }
        for tag in opt_str_vec(obj, "dispatch_holds")? {
            if !dispatch_holds.contains(&tag) {
                dispatch_holds.push(tag);
            }
        }

        Ok(Self {
            id: id.to_owned(),
            title: opt_str(obj, "title")?.unwrap_or_default(),
            url: opt_str(obj, "url")?,
            state: opt_str(obj, "state")?.unwrap_or_default(),
            status: opt_str(obj, "status")?.unwrap_or_default(),
            wave: opt_u64(obj, "wave")?.unwrap_or(0),
            rank: opt_u64(obj, "rank")?,
            milestone: opt_str(obj, "milestone")?,
            opaque: opt_bool(obj, "opaque")?.unwrap_or(false),
            untrusted: opt_bool(obj, "untrusted")?.unwrap_or(false),
            has_inline_admission_fields,
            holds,
            meters,
            dispatch_holds,
        })
    }

    /// Returns `true` when this node is open and executable (not `done`, `opaque`, or `untrusted`).
    pub fn is_open_executable(&self) -> bool {
        self.state != "done" && !self.opaque && !self.untrusted
    }
}

/// Validated Taskalisk `dag.json` document preserving the original JSON value for exact
/// canonical SHA-256 hashing and round-trip persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskaliskDag {
    /// Content hash provided by Taskalisk for plan-to-DAG parity checks.
    pub artifact_hash: Option<String>,
    /// Source repository and roots metadata.
    pub source: DagSource,
    /// All DAG nodes.
    pub nodes: Vec<DagNode>,
    /// Declared and reduced dependency edges.
    pub edges: DagEdges,
    /// Original Taskalisk frontier ordering.
    pub frontier: Vec<String>,
    /// Critical path node IDs.
    pub critical_path: Vec<String>,
    /// Optional embedded admission block (when pre-attached to `dag.json`).
    pub embedded_admission: Option<DagAdmission>,
    /// Preserved raw JSON object for byte-exact canonical serialization and hashing.
    pub raw_json: JsonValue,
}

impl TaskaliskDag {
    /// Parses and validates a raw `dag.json` string, matching Bash `validate_dag_json`.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidJson`] or [`UsageError::InvalidDag`] when invalid.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let value = parse_json(raw)?;
        Self::from_json(&value)
    }

    /// Validates and decodes a [`TaskaliskDag`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidDag`] if `.nodes` or `.edges.{declared|reduced}` are invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let Some(obj) = value.as_object() else {
            return Err(UsageError::InvalidDag {
                detail: "expected object with .nodes array (non-empty .id) and .edges.{declared|reduced} array".to_owned(),
            });
        };
        let Some(nodes_arr) = obj.get("nodes").and_then(JsonValue::as_array) else {
            return Err(UsageError::InvalidDag {
                detail: "expected object with .nodes array (non-empty .id) and .edges.{declared|reduced} array".to_owned(),
            });
        };
        let mut nodes = Vec::with_capacity(nodes_arr.len());
        for node_val in nodes_arr {
            nodes.push(DagNode::from_json(node_val)?);
        }

        let Some(edges_obj) = obj.get("edges").and_then(JsonValue::as_object) else {
            return Err(UsageError::InvalidDag {
                detail: "expected object with .nodes array (non-empty .id) and .edges.{declared|reduced} array".to_owned(),
            });
        };
        let declared_opt = edges_obj.get("declared").and_then(JsonValue::as_array);
        let reduced_opt = edges_obj.get("reduced").and_then(JsonValue::as_array);
        if declared_opt.is_none() && reduced_opt.is_none() {
            return Err(UsageError::InvalidDag {
                detail: "expected object with .nodes array (non-empty .id) and .edges.{declared|reduced} array".to_owned(),
            });
        }

        let mut declared = Vec::new();
        if let Some(arr) = declared_opt {
            for edge_val in arr {
                declared.push(DagEdge::from_json(edge_val)?);
            }
        }
        let mut reduced = Vec::new();
        if let Some(arr) = reduced_opt {
            for edge_val in arr {
                reduced.push(DagEdge::from_json(edge_val)?);
            }
        }

        let source = if let Some(src_obj) = obj.get("source").and_then(JsonValue::as_object) {
            DagSource {
                repository: opt_non_empty_str(src_obj, "repository")?,
                roots: opt_str_vec(src_obj, "roots")?,
            }
        } else {
            DagSource::default()
        };

        let embedded_admission = match obj.get("admission") {
            Some(adm_val) if adm_val.as_object().is_some() => {
                Some(DagAdmission::from_json(adm_val)?)
            }
            _ => None,
        };

        Ok(Self {
            artifact_hash: opt_non_empty_str(obj, "artifact_hash")?,
            source,
            nodes,
            edges: DagEdges { declared, reduced },
            frontier: opt_str_vec(obj, "frontier")?,
            critical_path: opt_str_vec(obj, "critical_path")?,
            embedded_admission,
            raw_json: value.clone(),
        })
    }

    /// Returns the deduplicated union of declared and reduced edges using normalized endpoints.
    pub fn all_normalized_edges(&self) -> Vec<(String, String)> {
        let mut seen = BTreeSet::new();
        let primary = if self.edges.declared.is_empty() {
            &self.edges.reduced
        } else {
            &self.edges.declared
        };
        for edge in primary.iter().chain(self.edges.reduced.iter()) {
            let from = normalize_issue_key(&edge.from);
            let to = normalize_issue_key(&edge.to);
            seen.insert((from, to));
        }
        seen.into_iter().collect()
    }
}

/// Per-node Taskalisk admission metadata (`holds`, `meters`, `status`, `dispatch_holds`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionNode {
    /// Original issue identifier string.
    pub id: String,
    /// Lifecycle status (`open`, `blocked`, etc.).
    pub status: String,
    /// Exclusive `.holds` keys.
    pub holds: Vec<String>,
    /// Capacity-limited `.meters` slot requirements.
    pub meters: Vec<MeterRequest>,
    /// Active dispatch hold tags (e.g. `status_blocked`, `lifecycle:L2:violation`).
    pub dispatch_holds: Vec<String>,
}

impl AdmissionNode {
    /// Decodes an [`AdmissionNode`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if the JSON structure is invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "admission_node")?;
        Ok(Self {
            id: opt_str(obj, "id")?.unwrap_or_default(),
            status: opt_str(obj, "status")?.unwrap_or_else(|| "open".to_owned()),
            holds: opt_str_vec(obj, "holds")?,
            meters: normalize_meters(obj.get("meters"))?,
            dispatch_holds: opt_str_vec(obj, "dispatch_holds")?,
        })
    }

    /// Serializes this [`AdmissionNode`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("id".to_owned(), JsonValue::from(self.id.as_str()));
        map.insert("status".to_owned(), JsonValue::from(self.status.as_str()));
        map.insert("holds".to_owned(), str_vec_to_json(&self.holds));
        map.insert(
            "meters".to_owned(),
            JsonValue::Array(self.meters.iter().map(MeterRequest::to_json).collect()),
        );
        map.insert(
            "dispatch_holds".to_owned(),
            str_vec_to_json(&self.dispatch_holds),
        );
        JsonValue::Object(map)
    }
}

/// Admission verification record stored inside [`DagContainer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagAdmission {
    /// Whether admission metadata is complete and `claim-next` is permitted.
    pub complete: bool,
    /// Admission source identifier (`taskalisk-plan`, `inline-dag`, `empty-dag`,
    /// `unadmitted-override`, `dag-only`).
    pub source: String,
    /// Verified `artifact_hash` when sourced from a Taskalisk plan.
    pub artifact_hash: Option<String>,
    /// Explanation when `complete == false`.
    pub reason: Option<String>,
    /// Present and `true` when explicitly overridden with `--allow-unadmitted-dag`.
    pub unadmitted_override: Option<bool>,
    /// Semaphore capacities (including unknown semaphores defaulted to `1`).
    pub sem_capacities: BTreeMap<String, u64>,
    /// Semaphore names reported by Taskalisk with unknown capacity treated as `1`.
    pub unknown_semaphores: Vec<String>,
    /// Per-node admission metadata keyed by normalized issue ID.
    pub nodes: BTreeMap<String, AdmissionNode>,
}

impl DagAdmission {
    /// Decodes a [`DagAdmission`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields have invalid types.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "dag_admission")?;
        let mut nodes = BTreeMap::new();
        if let Some(JsonValue::Object(map)) = obj.get("nodes") {
            for (k, v) in map {
                nodes.insert(normalize_issue_key(k), AdmissionNode::from_json(v)?);
            }
        }
        Ok(Self {
            complete: opt_bool(obj, "complete")?.unwrap_or(false),
            source: opt_str(obj, "source")?.unwrap_or_default(),
            artifact_hash: opt_non_empty_str(obj, "artifact_hash")?,
            reason: opt_non_empty_str(obj, "reason")?,
            unadmitted_override: opt_bool(obj, "unadmitted_override")?,
            sem_capacities: parse_u64_map(obj.get("sem_capacities"))?,
            unknown_semaphores: opt_str_vec(obj, "unknown_semaphores")?,
            nodes,
        })
    }

    /// Serializes this [`DagAdmission`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("complete".to_owned(), JsonValue::from(self.complete));
        map.insert("source".to_owned(), JsonValue::from(self.source.as_str()));
        if let Some(hash) = &self.artifact_hash {
            map.insert("artifact_hash".to_owned(), JsonValue::from(hash.as_str()));
        }
        if let Some(reason) = &self.reason {
            map.insert("reason".to_owned(), JsonValue::from(reason.as_str()));
        }
        if let Some(override_flag) = self.unadmitted_override {
            map.insert(
                "unadmitted_override".to_owned(),
                JsonValue::from(override_flag),
            );
        }
        map.insert(
            "sem_capacities".to_owned(),
            u64_map_to_json(&self.sem_capacities),
        );
        if !self.unknown_semaphores.is_empty() || self.source == "taskalisk-plan" {
            map.insert(
                "unknown_semaphores".to_owned(),
                str_vec_to_json(&self.unknown_semaphores),
            );
        }
        map.insert(
            "nodes".to_owned(),
            JsonValue::Object(
                self.nodes
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect(),
            ),
        );
        JsonValue::Object(map)
    }
}

/// Persisted `schema_version: 2` DAG container at `refs/symphony/concerts/<cid>/dag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagContainer {
    /// Wire schema version (`2`).
    pub schema_version: u32,
    /// Concert identifier (may be empty on minimal test probes).
    pub concert_id: String,
    /// Optional roadmap issue reference.
    pub roadmap: Option<String>,
    /// Execution repository scope (`owner/repo`), when declared.
    pub execution_repo: Option<String>,
    /// Capture timestamp (UTC ISO-8601).
    pub captured_at: String,
    /// DAG ingestion source (`taskalisk`, `dag-file`, `dag-file+plan`).
    pub source: String,
    /// Canonical SHA-256 of compact sorted `dag` JSON + newline.
    pub dag_sha256: String,
    /// Optional Parley receipt path.
    pub receipt: Option<String>,
    /// Optional admission metadata (`None` on legacy containers, which fail closed).
    pub admission: Option<DagAdmission>,
    /// Validated Taskalisk DAG payload.
    pub dag: TaskaliskDag,
}

impl DagContainer {
    /// Parses a [`DagContainer`] from a JSON string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if parsing or DAG validation fails.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let value = parse_json(raw)?;
        Self::from_json(&value)
    }

    /// Decodes a [`DagContainer`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if `.dag` is missing or invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "dag_container")?;
        let schema_v = opt_u64(obj, "schema_version")?.unwrap_or(u64::from(SCHEMA_VERSION));
        let schema_version = u32::try_from(schema_v).map_err(|_| UsageError::InvalidPayload {
            detail: format!("invalid dag container schema_version '{schema_v}'"),
        })?;
        let dag_val = obj.get("dag").ok_or_else(|| UsageError::InvalidDag {
            detail: "dag container missing 'dag' field".to_owned(),
        })?;
        let dag = TaskaliskDag::from_json(dag_val)?;
        let admission = match obj.get("admission") {
            None | Some(JsonValue::Null) => None,
            Some(adm_val) => Some(DagAdmission::from_json(adm_val)?),
        };
        Ok(Self {
            schema_version,
            concert_id: opt_str(obj, "concert_id")?.unwrap_or_default(),
            roadmap: opt_non_empty_str(obj, "roadmap")?,
            execution_repo: opt_non_empty_str(obj, "execution_repo")?,
            captured_at: opt_str(obj, "captured_at")?.unwrap_or_default(),
            source: opt_str(obj, "source")?.unwrap_or_default(),
            dag_sha256: opt_str(obj, "dag_sha256")?.unwrap_or_default(),
            receipt: opt_non_empty_str(obj, "receipt")?,
            admission,
            dag,
        })
    }

    /// Returns `true` iff `.admission.complete == true` (fail closed when missing or false).
    pub fn is_admission_complete(&self) -> bool {
        self.admission.as_ref().is_some_and(|a| a.complete)
    }

    /// Serializes this [`DagContainer`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert(
            "schema_version".to_owned(),
            JsonValue::from(self.schema_version),
        );
        map.insert(
            "concert_id".to_owned(),
            JsonValue::from(self.concert_id.as_str()),
        );
        map.insert(
            "roadmap".to_owned(),
            JsonValue::from(self.roadmap.as_deref()),
        );
        map.insert(
            "execution_repo".to_owned(),
            JsonValue::from(self.execution_repo.as_deref()),
        );
        map.insert(
            "captured_at".to_owned(),
            JsonValue::from(self.captured_at.as_str()),
        );
        map.insert("source".to_owned(), JsonValue::from(self.source.as_str()));
        map.insert(
            "dag_sha256".to_owned(),
            JsonValue::from(self.dag_sha256.as_str()),
        );
        map.insert(
            "receipt".to_owned(),
            JsonValue::from(self.receipt.as_deref()),
        );
        if let Some(adm) = &self.admission {
            map.insert("admission".to_owned(), adm.to_json());
        }
        map.insert("dag".to_owned(), self.dag.raw_json.clone());
        JsonValue::Object(map)
    }
}
