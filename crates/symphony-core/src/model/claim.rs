//! Claim payloads (qualified v2 and legacy numeric v1), remote admission ledger, and
//! write-ahead pending-merge intents.

use std::collections::BTreeMap;

use crate::error::UsageError;
use crate::json::{JsonObject, JsonValue, parse_json};
use crate::model::identifiers::{IssueId, normalize_issue_key};
use crate::model::state::{opt_str, opt_str_vec, opt_u64, req_object, req_str, str_vec_to_json};

/// A normalized Taskalisk `.meters` capacity request (`name` + slot count).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MeterRequest {
    /// Semaphore / meter resource name (e.g. `gpu`).
    pub name: String,
    /// Number of slots required (defaults to `1`).
    pub slots: u64,
}

impl MeterRequest {
    /// Serializes this [`MeterRequest`] to `{ "name": ..., "slots": ... }`.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("name".to_owned(), JsonValue::from(self.name.as_str()));
        map.insert("slots".to_owned(), JsonValue::from(self.slots));
        JsonValue::Object(map)
    }
}

/// Normalizes a JSON array of Taskalisk meter entries (objects `{name, slots}`, `"name*N"`, or
/// `"name"`), summing duplicate meter names and sorting lexicographically by name.
///
/// Matches Bash `norm_meters` in `lib/symphony/graph.sh`.
///
/// # Errors
///
/// Returns [`UsageError::InvalidPayload`] if a meter specification contains a malformed slot count.
pub fn normalize_meters(value: Option<&JsonValue>) -> Result<Vec<MeterRequest>, UsageError> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = val.as_array() else {
        return Err(UsageError::InvalidPayload {
            detail: "meters field must be a JSON array".to_owned(),
        });
    };

    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    for item in items {
        match item {
            JsonValue::Object(obj) => {
                let name = match obj.get("name") {
                    Some(JsonValue::String(s)) => s.clone(),
                    Some(other) => other.to_compact_string(),
                    None => continue,
                };
                let slots = match obj.get("slots") {
                    None | Some(JsonValue::Null) => 1u64,
                    Some(slot_val) => parse_slot_value(slot_val, &name)?,
                };
                let entry = totals.entry(name).or_insert(0);
                *entry = entry.saturating_add(slots);
            }
            JsonValue::String(spec) => {
                let (name, slots) = if let Some((n, s)) = spec.split_once('*') {
                    let parsed = s.parse::<u64>().map_err(|_| UsageError::InvalidPayload {
                        detail: format!("invalid meter slot count in '{spec}'"),
                    })?;
                    (n.to_owned(), parsed)
                } else {
                    (spec.clone(), 1u64)
                };
                let entry = totals.entry(name).or_insert(0);
                *entry = entry.saturating_add(slots);
            }
            _ => {}
        }
    }

    Ok(totals
        .into_iter()
        .map(|(name, slots)| MeterRequest { name, slots })
        .collect())
}

fn parse_slot_value(val: &JsonValue, name: &str) -> Result<u64, UsageError> {
    if let Some(n) = val.as_u64() {
        return Ok(n);
    }
    if let Some(s) = val.as_str()
        && let Ok(n) = s.parse::<u64>()
    {
        return Ok(n);
    }
    Err(UsageError::InvalidPayload {
        detail: format!("invalid meter slot value for '{name}'"),
    })
}

/// Worker claim payload persisted under `refs/symphony/claims/...` (supports both v2 qualified
/// claims and v1 legacy numeric claims).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimPayload {
    /// Wire schema version (`2` for qualified claims; `1` for legacy numeric claims).
    pub schema_version: u32,
    /// Canonical issue identifier (`owner/repo#N`, or empty/unqualified on legacy payloads).
    pub issue: String,
    /// Numeric issue number.
    pub issue_num: u64,
    /// Issue title snapshot.
    pub title: String,
    /// Owning concert identifier.
    pub concert_id: String,
    /// Worker holder identifier.
    pub holder: String,
    /// Full Git ref path (`refs/symphony/claims/...`), when present or enriched.
    pub claim_ref: Option<String>,
    /// Worker branch name.
    pub branch: String,
    /// Worker worktree path.
    pub worktree: String,
    /// Snapshot of reserved Taskalisk `.holds` keys.
    pub holds: Vec<String>,
    /// Snapshot of reserved Taskalisk `.meters` slots.
    pub meters: Vec<MeterRequest>,
    /// Claim acquisition timestamp (UTC ISO-8601).
    pub claimed_at: String,
    /// Active train branch at claim time.
    pub base_train: String,
}

impl ClaimPayload {
    /// Parses a [`ClaimPayload`] from a JSON string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if JSON parsing or field decoding fails.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let value = parse_json(raw)?;
        Self::from_json(&value)
    }

    /// Decodes a [`ClaimPayload`] from a parsed [`JsonValue`], transparently accepting both
    /// `schema_version: 2` and legacy `schema_version: 1` (or minimal legacy) payloads.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if the value is not a JSON object or contains invalid field types.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "claim")?;
        let schema_v = opt_u64(obj, "schema_version")?.unwrap_or(1);
        let schema_version = u32::try_from(schema_v).map_err(|_| UsageError::InvalidPayload {
            detail: format!("invalid claim schema_version '{schema_v}'"),
        })?;
        Ok(Self {
            schema_version,
            issue: opt_str(obj, "issue")?.unwrap_or_default(),
            issue_num: opt_u64(obj, "issue_num")?.unwrap_or(0),
            title: opt_str(obj, "title")?.unwrap_or_default(),
            concert_id: opt_str(obj, "concert_id")?.unwrap_or_default(),
            holder: opt_str(obj, "holder")?.unwrap_or_default(),
            claim_ref: opt_str(obj, "claim_ref")?,
            branch: opt_str(obj, "branch")?.unwrap_or_default(),
            worktree: opt_str(obj, "worktree")?.unwrap_or_default(),
            holds: opt_str_vec(obj, "holds")?,
            meters: normalize_meters(obj.get("meters"))?,
            claimed_at: opt_str(obj, "claimed_at")?.unwrap_or_default(),
            base_train: opt_str(obj, "base_train")?.unwrap_or_default(),
        })
    }

    /// Serializes this [`ClaimPayload`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert(
            "schema_version".to_owned(),
            JsonValue::from(self.schema_version),
        );
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("issue_num".to_owned(), JsonValue::from(self.issue_num));
        map.insert("title".to_owned(), JsonValue::from(self.title.as_str()));
        map.insert(
            "concert_id".to_owned(),
            JsonValue::from(self.concert_id.as_str()),
        );
        map.insert("holder".to_owned(), JsonValue::from(self.holder.as_str()));
        if let Some(cref) = &self.claim_ref {
            map.insert("claim_ref".to_owned(), JsonValue::from(cref.as_str()));
        }
        map.insert("branch".to_owned(), JsonValue::from(self.branch.as_str()));
        map.insert(
            "worktree".to_owned(),
            JsonValue::from(self.worktree.as_str()),
        );
        map.insert("holds".to_owned(), str_vec_to_json(&self.holds));
        map.insert(
            "meters".to_owned(),
            JsonValue::Array(self.meters.iter().map(MeterRequest::to_json).collect()),
        );
        map.insert(
            "claimed_at".to_owned(),
            JsonValue::from(self.claimed_at.as_str()),
        );
        map.insert(
            "base_train".to_owned(),
            JsonValue::from(self.base_train.as_str()),
        );
        JsonValue::Object(map)
    }

    /// Returns `true` when this legacy numeric claim belongs to `target` (either because its
    /// `.issue` field is empty/unqualified or matches `target` case-insensitively).
    ///
    /// Matches Bash `find_claim_ref_for_issue` upgrade-safety semantics in `lib/symphony/refs.sh`.
    pub fn legacy_matches_issue(&self, target: &IssueId) -> bool {
        if self.issue.is_empty() || IssueId::parse(&self.issue).is_err() {
            return true;
        }
        normalize_issue_key(&self.issue) == target.normalized()
    }

    /// Returns the deduplication key used by `list_all_claims_json` (normalized `.issue`,
    /// falling back to `.claim_ref` or `.issue_num`).
    pub fn dedup_key(&self) -> String {
        if !self.issue.is_empty() {
            return normalize_issue_key(&self.issue);
        }
        if let Some(cref) = &self.claim_ref {
            return cref.clone();
        }
        self.issue_num.to_string()
    }
}

/// Shared remote admission ledger persisted at `refs/symphony/admission`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionLedger {
    /// Wire schema version (`1`).
    pub schema_version: u32,
    /// Monotonically incremented generation counter.
    pub generation: u64,
    /// Active remote claim reservations keyed by normalized issue ID.
    pub claims: BTreeMap<String, ClaimPayload>,
}

impl Default for AdmissionLedger {
    fn default() -> Self {
        Self {
            schema_version: 1,
            generation: 0,
            claims: BTreeMap::new(),
        }
    }
}

impl AdmissionLedger {
    /// Decodes an [`AdmissionLedger`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if the JSON is malformed.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "admission_ledger")?;
        let schema_v = opt_u64(obj, "schema_version")?.unwrap_or(1);
        let schema_version = u32::try_from(schema_v).map_err(|_| UsageError::InvalidPayload {
            detail: format!("invalid admission ledger schema_version '{schema_v}'"),
        })?;
        let generation = opt_u64(obj, "generation")?.unwrap_or(0);
        let mut claims = BTreeMap::new();
        if let Some(JsonValue::Object(map)) = obj.get("claims") {
            for (k, v) in map {
                claims.insert(k.clone(), ClaimPayload::from_json(v)?);
            }
        }
        Ok(Self {
            schema_version,
            generation,
            claims,
        })
    }

    /// Records a claim in the ledger, incrementing `generation`.
    #[must_use]
    pub fn with_claim(&self, claim: ClaimPayload) -> Self {
        let mut next = self.clone();
        next.schema_version = 1;
        next.generation = next.generation.saturating_add(1);
        let key = normalize_issue_key(&claim.issue);
        next.claims.insert(key, claim);
        next
    }

    /// Removes a claim by canonical issue key, incrementing `generation` if present.
    pub fn without_claim(&self, canonical_issue: &str) -> Option<Self> {
        let key = normalize_issue_key(canonical_issue);
        if !self.claims.contains_key(&key) {
            return None;
        }
        let mut next = self.clone();
        next.generation = next.generation.saturating_add(1);
        next.claims.remove(&key);
        Some(next)
    }

    /// Serializes this [`AdmissionLedger`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert(
            "schema_version".to_owned(),
            JsonValue::from(self.schema_version),
        );
        map.insert("generation".to_owned(), JsonValue::from(self.generation));
        map.insert(
            "claims".to_owned(),
            JsonValue::Object(
                self.claims
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect(),
            ),
        );
        JsonValue::Object(map)
    }
}

/// Write-ahead boarding intent persisted at
/// `refs/symphony/concerts/<cid>/pending-merges/<claim_key>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMergeIntent {
    /// Wire schema version (`1`).
    pub schema_version: u32,
    /// Concert identifier.
    pub concert_id: String,
    /// Target train slug.
    pub train: String,
    /// Target train branch name.
    pub train_branch: String,
    /// Canonical issue identifier being boarded.
    pub issue: String,
    /// Worker branch name being merged.
    pub branch: String,
    /// Train HEAD commit SHA prior to running `git merge --no-ff`.
    pub before_train_sha: String,
    /// Worker branch tip commit SHA prior to merging.
    pub task_tip_sha: String,
    /// Exact merge commit subject message.
    pub merge_msg: String,
    /// Creation timestamp (UTC ISO-8601).
    pub created_at: String,
}

impl PendingMergeIntent {
    /// Parses a [`PendingMergeIntent`] from a JSON string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if JSON parsing or validation fails.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let value = parse_json(raw)?;
        Self::from_json(&value)
    }

    /// Decodes a [`PendingMergeIntent`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "pending_merge_intent")?;
        let schema_v = opt_u64(obj, "schema_version")?.unwrap_or(1);
        let schema_version = u32::try_from(schema_v).map_err(|_| UsageError::InvalidPayload {
            detail: format!("invalid pending_merge schema_version '{schema_v}'"),
        })?;
        Ok(Self {
            schema_version,
            concert_id: req_str(obj, "concert_id")?.to_owned(),
            train: req_str(obj, "train")?.to_owned(),
            train_branch: req_str(obj, "train_branch")?.to_owned(),
            issue: req_str(obj, "issue")?.to_owned(),
            branch: req_str(obj, "branch")?.to_owned(),
            before_train_sha: req_str(obj, "before_train_sha")?.to_owned(),
            task_tip_sha: req_str(obj, "task_tip_sha")?.to_owned(),
            merge_msg: req_str(obj, "merge_msg")?.to_owned(),
            created_at: opt_str(obj, "created_at")?.unwrap_or_default(),
        })
    }

    /// Serializes this [`PendingMergeIntent`] to wire-compatible JSON.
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
        map.insert("train".to_owned(), JsonValue::from(self.train.as_str()));
        map.insert(
            "train_branch".to_owned(),
            JsonValue::from(self.train_branch.as_str()),
        );
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("branch".to_owned(), JsonValue::from(self.branch.as_str()));
        map.insert(
            "before_train_sha".to_owned(),
            JsonValue::from(self.before_train_sha.as_str()),
        );
        map.insert(
            "task_tip_sha".to_owned(),
            JsonValue::from(self.task_tip_sha.as_str()),
        );
        map.insert(
            "merge_msg".to_owned(),
            JsonValue::from(self.merge_msg.as_str()),
        );
        map.insert(
            "created_at".to_owned(),
            JsonValue::from(self.created_at.as_str()),
        );
        JsonValue::Object(map)
    }

    /// Returns `true` when this pending intent matches the exact retry tuple.
    pub fn matches_retry(
        &self,
        concert_id: &str,
        train_slug: &str,
        canonical_issue: &str,
        branch: &str,
        task_tip_sha: &str,
    ) -> bool {
        self.concert_id == concert_id
            && self.train == train_slug
            && normalize_issue_key(&self.issue) == normalize_issue_key(canonical_issue)
            && self.branch == branch
            && self.task_tip_sha == task_tip_sha
            && !self.before_train_sha.is_empty()
    }
}
