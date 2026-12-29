//! Discovery queue models persisted at `refs/symphony/concerts/<cid>/discoveries`.

use crate::error::UsageError;
use crate::json::{JsonObject, JsonValue, parse_json};
use crate::model::identifiers::{ConcertId, DiscoveryKind, DiscoveryStatus};
use crate::model::state::{opt_str, opt_str_vec, opt_u64, req_object, req_str, str_vec_to_json};

/// A single discovery ticket (`D-001`, `D-002`, ...) filed by `park`, `eject`, or `discovery-add`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryTicket {
    /// Ticket identifier (e.g. `D-001`).
    pub id: String,
    /// Optional canonical issue identifier.
    pub issue: Option<String>,
    /// Optional numeric issue number.
    pub issue_num: Option<u64>,
    /// Ticket kind (`failed`, `missing-edge`, `new-task`, `blocked`).
    pub kind: DiscoveryKind,
    /// Human-readable reason.
    pub reason: String,
    /// Optional attached evidence snippet (capped at 16 KiB by callers).
    pub evidence: Option<String>,
    /// Optional worker branch name.
    pub branch: Option<String>,
    /// Impacted downstream tasks (present on ejection tickets).
    pub impacted_downstream: Option<Vec<String>>,
    /// Impacted merged tasks (present on ejection tickets).
    pub impacted_merged: Option<Vec<String>>,
    /// Impacted self-concert claimed tasks (present on ejection tickets).
    pub impacted_claimed: Option<Vec<String>>,
    /// Impacted foreign-concert claimed tasks (present on ejection tickets).
    pub impacted_foreign_claimed: Option<Vec<String>>,
    /// Ticket lifecycle status (`open` or `resolved`).
    pub status: DiscoveryStatus,
    /// Creation timestamp (UTC ISO-8601).
    pub created_at: String,
    /// Resolution timestamp when resolved (UTC ISO-8601).
    pub resolved_at: Option<String>,
    /// Resolution note when resolved.
    pub resolution: Option<String>,
}

impl DiscoveryTicket {
    /// Decodes a [`DiscoveryTicket`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "discovery_ticket")?;
        let kind = DiscoveryKind::parse(req_str(obj, "kind")?)?;
        let status = DiscoveryStatus::parse(opt_str(obj, "status")?.as_deref().unwrap_or("open"))?;
        Ok(Self {
            id: req_str(obj, "id")?.to_owned(),
            issue: opt_str(obj, "issue")?,
            issue_num: opt_u64(obj, "issue_num")?,
            kind,
            reason: req_str(obj, "reason")?.to_owned(),
            evidence: opt_str(obj, "evidence")?,
            branch: opt_str(obj, "branch")?,
            impacted_downstream: opt_present_str_vec(obj, "impacted_downstream")?,
            impacted_merged: opt_present_str_vec(obj, "impacted_merged")?,
            impacted_claimed: opt_present_str_vec(obj, "impacted_claimed")?,
            impacted_foreign_claimed: opt_present_str_vec(obj, "impacted_foreign_claimed")?,
            status,
            created_at: opt_str(obj, "created_at")?.unwrap_or_default(),
            resolved_at: opt_str(obj, "resolved_at")?,
            resolution: opt_str(obj, "resolution")?,
        })
    }

    /// Serializes this [`DiscoveryTicket`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("id".to_owned(), JsonValue::from(self.id.as_str()));
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_deref()));
        map.insert("issue_num".to_owned(), JsonValue::from(self.issue_num));
        map.insert("kind".to_owned(), JsonValue::from(self.kind.as_str()));
        map.insert("reason".to_owned(), JsonValue::from(self.reason.as_str()));
        map.insert(
            "evidence".to_owned(),
            JsonValue::from(self.evidence.as_deref()),
        );
        map.insert("branch".to_owned(), JsonValue::from(self.branch.as_deref()));
        if let Some(items) = &self.impacted_downstream {
            map.insert("impacted_downstream".to_owned(), str_vec_to_json(items));
        }
        if let Some(items) = &self.impacted_merged {
            map.insert("impacted_merged".to_owned(), str_vec_to_json(items));
        }
        if let Some(items) = &self.impacted_claimed {
            map.insert("impacted_claimed".to_owned(), str_vec_to_json(items));
        }
        if let Some(items) = &self.impacted_foreign_claimed {
            map.insert(
                "impacted_foreign_claimed".to_owned(),
                str_vec_to_json(items),
            );
        }
        map.insert("status".to_owned(), JsonValue::from(self.status.as_str()));
        map.insert(
            "created_at".to_owned(),
            JsonValue::from(self.created_at.as_str()),
        );
        map.insert(
            "resolved_at".to_owned(),
            JsonValue::from(self.resolved_at.as_deref()),
        );
        map.insert(
            "resolution".to_owned(),
            JsonValue::from(self.resolution.as_deref()),
        );
        JsonValue::Object(map)
    }
}

/// Persisted `schema_version: 1` discoveries queue at `refs/symphony/concerts/<cid>/discoveries`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveriesContainer {
    /// Wire schema version (`1`).
    pub schema_version: u32,
    /// Concert identifier.
    pub concert_id: ConcertId,
    /// Next sequential ticket number (`1` -> `D-001`).
    pub next_seq: u64,
    /// Ordered list of discovery tickets.
    pub tickets: Vec<DiscoveryTicket>,
}

impl DiscoveriesContainer {
    /// Creates an empty initial discoveries queue for `concert_id`.
    pub const fn new(concert_id: ConcertId) -> Self {
        Self {
            schema_version: 1,
            concert_id,
            next_seq: 1,
            tickets: Vec::new(),
        }
    }

    /// Formats the next ticket identifier (`D-001`, `D-002`, ...) without mutating `self`.
    pub fn next_ticket_id(&self) -> String {
        format!("D-{:03}", self.next_seq)
    }

    /// Parses a [`DiscoveriesContainer`] from a JSON string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if JSON parsing or field validation fails.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let value = parse_json(raw)?;
        Self::from_json(&value)
    }

    /// Decodes a [`DiscoveriesContainer`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "discoveries")?;
        let schema_v = opt_u64(obj, "schema_version")?.unwrap_or(1);
        let schema_version = u32::try_from(schema_v).map_err(|_| UsageError::InvalidPayload {
            detail: format!("invalid discoveries schema_version '{schema_v}'"),
        })?;
        let concert_id = ConcertId::parse(req_str(obj, "concert_id")?)?;
        let next_seq = opt_u64(obj, "next_seq")?.unwrap_or(1);
        let tickets = match obj.get("tickets") {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(JsonValue::Array(arr)) => arr
                .iter()
                .map(DiscoveryTicket::from_json)
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => {
                return Err(UsageError::InvalidPayload {
                    detail: "discoveries.tickets must be a JSON array".to_owned(),
                });
            }
        };
        Ok(Self {
            schema_version,
            concert_id,
            next_seq,
            tickets,
        })
    }

    /// Serializes this [`DiscoveriesContainer`] to wire-compatible JSON.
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
        map.insert("next_seq".to_owned(), JsonValue::from(self.next_seq));
        map.insert(
            "tickets".to_owned(),
            JsonValue::Array(self.tickets.iter().map(DiscoveryTicket::to_json).collect()),
        );
        JsonValue::Object(map)
    }
}

fn opt_present_str_vec(obj: &JsonObject, key: &str) -> Result<Option<Vec<String>>, UsageError> {
    if !obj.contains_key(key) {
        return Ok(None);
    }
    opt_str_vec(obj, key).map(Some)
}
