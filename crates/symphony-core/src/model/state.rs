//! Typed `schema_version: 2` concert state models and wire JSON codecs.

use std::collections::BTreeMap;

use crate::error::UsageError;
use crate::json::{JsonObject, JsonValue, parse_json};
use crate::metadata::SCHEMA_VERSION;
use crate::model::identifiers::{ConcertId, DiscoveryKind, RepoSlug, TrainSlug};
use crate::model::review::{
    ReviewPolicy, TrainReviewRecord, parse_train_reviews_map, train_reviews_to_json,
};

/// Default hard maximum number of issues boarded per integration train.
pub const DEFAULT_TRAIN_MAX_ISSUES: u64 = 5;

/// Default maximum number of unlanded in-flight trains allowed before `flip-train` backpressure
/// refuses departure.
pub const DEFAULT_MAX_IN_FLIGHT_TRAINS: u64 = 1;

/// Persisted per-concert train limits (`state.train_limits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrainLimits {
    /// Hard maximum number of issues allowed on a single train (positive integer; default `5`).
    pub max_issues: u64,
    /// Optional hard maximum cumulative changed files relative to `active_train.base_ref`.
    pub max_files: Option<u64>,
    /// Optional hard maximum cumulative changed lines (additions + deletions) relative to
    /// `active_train.base_ref`.
    pub max_lines: Option<u64>,
    /// Maximum number of unlanded trains allowed in `in_flight_trains` before `flip-train`
    /// refuses departure (positive integer; default `1`).
    pub max_in_flight_trains: u64,
}

impl Default for TrainLimits {
    fn default() -> Self {
        Self {
            max_issues: DEFAULT_TRAIN_MAX_ISSUES,
            max_files: None,
            max_lines: None,
            max_in_flight_trains: DEFAULT_MAX_IN_FLIGHT_TRAINS,
        }
    }
}

impl TrainLimits {
    /// Constructs validated [`TrainLimits`], rejecting zero values for any configured cap.
    ///
    /// Sets `max_in_flight_trains` to [`DEFAULT_MAX_IN_FLIGHT_TRAINS`] (`1`); chain
    /// [`Self::with_max_in_flight_trains`] to configure a custom backpressure limit.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidTrainLimit`] if any provided cap is `0`.
    pub fn new(
        max_issues: u64,
        max_files: Option<u64>,
        max_lines: Option<u64>,
    ) -> Result<Self, UsageError> {
        if max_issues == 0 {
            return Err(UsageError::InvalidTrainLimit {
                flag: "--train-max-issues".to_owned(),
                value: "0".to_owned(),
            });
        }
        if max_files == Some(0) {
            return Err(UsageError::InvalidTrainLimit {
                flag: "--train-max-files".to_owned(),
                value: "0".to_owned(),
            });
        }
        if max_lines == Some(0) {
            return Err(UsageError::InvalidTrainLimit {
                flag: "--train-max-lines".to_owned(),
                value: "0".to_owned(),
            });
        }
        Ok(Self {
            max_issues,
            max_files,
            max_lines,
            max_in_flight_trains: DEFAULT_MAX_IN_FLIGHT_TRAINS,
        })
    }

    /// Configures a validated `max_in_flight_trains` backpressure limit (`>= 1`).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidMaxInFlightTrains`] if `max_in_flight_trains == 0`.
    pub fn with_max_in_flight_trains(self, max_in_flight_trains: u64) -> Result<Self, UsageError> {
        if max_in_flight_trains == 0 {
            return Err(UsageError::InvalidMaxInFlightTrains {
                value: "0".to_owned(),
            });
        }
        Ok(Self {
            max_in_flight_trains,
            ..self
        })
    }

    /// Validates all configured limit fields are non-zero.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidTrainLimit`] or [`UsageError::InvalidMaxInFlightTrains`] if
    /// any field is `0`.
    pub fn validate(self) -> Result<Self, UsageError> {
        let base = Self::new(self.max_issues, self.max_files, self.max_lines)?;
        base.with_max_in_flight_trains(self.max_in_flight_trains)
    }

    /// Applies an optional CLI `--train-max` override that may only tighten (never loosen or
    /// bypass) this concert's configured `max_issues` cap.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidTrainLimit`] if `override_max` is `Some(0)`.
    pub fn with_tightened_max_issues(self, override_max: Option<u64>) -> Result<Self, UsageError> {
        match override_max {
            None => Ok(self),
            Some(0) => Err(UsageError::InvalidTrainLimit {
                flag: "--train-max".to_owned(),
                value: "0".to_owned(),
            }),
            Some(limit) => Ok(Self {
                max_issues: self.max_issues.min(limit),
                ..self
            }),
        }
    }

    /// Returns `true` when either `max_files` or `max_lines` is configured.
    pub const fn has_diff_limits(self) -> bool {
        self.max_files.is_some() || self.max_lines.is_some()
    }

    /// Decodes [`TrainLimits`] from a JSON object.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidPayload`] if the value is not an object or contains zero,
    /// negative, or non-integer limits.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "train_limits")?;
        let max_issues = opt_u64(obj, "max_issues")?.unwrap_or(DEFAULT_TRAIN_MAX_ISSUES);
        let max_files = opt_u64(obj, "max_files")?;
        let max_lines = opt_u64(obj, "max_lines")?;
        let max_in_flight_trains =
            opt_u64(obj, "max_in_flight_trains")?.unwrap_or(DEFAULT_MAX_IN_FLIGHT_TRAINS);
        if max_issues == 0 {
            return Err(UsageError::InvalidPayload {
                detail: "field 'train_limits.max_issues' must be a positive integer".to_owned(),
            });
        }
        if max_files == Some(0) {
            return Err(UsageError::InvalidPayload {
                detail: "field 'train_limits.max_files' must be a positive integer or null"
                    .to_owned(),
            });
        }
        if max_lines == Some(0) {
            return Err(UsageError::InvalidPayload {
                detail: "field 'train_limits.max_lines' must be a positive integer or null"
                    .to_owned(),
            });
        }
        if max_in_flight_trains == 0 {
            return Err(UsageError::InvalidPayload {
                detail: "field 'train_limits.max_in_flight_trains' must be a positive integer"
                    .to_owned(),
            });
        }
        Ok(Self {
            max_issues,
            max_files,
            max_lines,
            max_in_flight_trains,
        })
    }

    /// Serializes [`TrainLimits`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("max_issues".to_owned(), JsonValue::from(self.max_issues));
        map.insert(
            "max_files".to_owned(),
            self.max_files.map_or(JsonValue::Null, JsonValue::from),
        );
        map.insert(
            "max_lines".to_owned(),
            self.max_lines.map_or(JsonValue::Null, JsonValue::from),
        );
        map.insert(
            "max_in_flight_trains".to_owned(),
            JsonValue::from(self.max_in_flight_trains),
        );
        JsonValue::Object(map)
    }
}

/// Metadata describing an active, in-flight, or landed integration train.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainInfo {
    /// Train slug (e.g. `a`, `b`, `t27`).
    pub slug: TrainSlug,
    /// Local Git branch name (e.g. `train/sym1/a` or adopted branch).
    pub branch: String,
    /// Worktree directory path for this train.
    pub worktree: String,
    /// Base branch ref from which this train was branched.
    pub base_ref: String,
    /// Whether this train adopted a pre-existing branch.
    pub adopted: bool,
    /// Creation timestamp (UTC ISO-8601).
    pub created_at: String,
    /// Optional timestamp when flipped from active to in-flight.
    pub flipped_at: Option<String>,
    /// Optional timestamp when marked landed.
    pub landed_at: Option<String>,
}

impl TrainInfo {
    /// Decodes a [`TrainInfo`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or malformed.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "train")?;
        let slug = TrainSlug::parse(req_str(obj, "slug")?)?;
        Ok(Self {
            slug,
            branch: req_str(obj, "branch")?.to_owned(),
            worktree: req_str(obj, "worktree")?.to_owned(),
            base_ref: opt_str(obj, "base_ref")?.unwrap_or_default(),
            adopted: opt_bool(obj, "adopted")?.unwrap_or(false),
            created_at: opt_str(obj, "created_at")?.unwrap_or_default(),
            flipped_at: opt_str(obj, "flipped_at")?,
            landed_at: opt_str(obj, "landed_at")?,
        })
    }

    /// Serializes this [`TrainInfo`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("slug".to_owned(), JsonValue::from(self.slug.as_str()));
        map.insert("branch".to_owned(), JsonValue::from(self.branch.as_str()));
        map.insert(
            "worktree".to_owned(),
            JsonValue::from(self.worktree.as_str()),
        );
        map.insert(
            "base_ref".to_owned(),
            JsonValue::from(self.base_ref.as_str()),
        );
        map.insert("adopted".to_owned(), JsonValue::from(self.adopted));
        map.insert(
            "created_at".to_owned(),
            JsonValue::from(self.created_at.as_str()),
        );
        if let Some(flipped_at) = &self.flipped_at {
            map.insert(
                "flipped_at".to_owned(),
                JsonValue::from(flipped_at.as_str()),
            );
        }
        if let Some(landed_at) = &self.landed_at {
            map.insert("landed_at".to_owned(), JsonValue::from(landed_at.as_str()));
        }
        JsonValue::Object(map)
    }
}

/// Record of an issue boarded onto a specific train.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainIssueRecord {
    /// Canonical issue identifier (`owner/repo#N`).
    pub issue: String,
    /// Numeric issue number.
    pub issue_num: u64,
    /// Worker branch name (`None` for adopted boarded entries).
    pub branch: Option<String>,
    /// Merge commit SHA on the train (`None` for adopted entries without SHA).
    pub merge_sha: Option<String>,
    /// Present and `true` for adopted boarded entries.
    pub adopted: Option<bool>,
    /// Boarding timestamp (UTC ISO-8601).
    pub merged_at: String,
}

impl TrainIssueRecord {
    /// Decodes a [`TrainIssueRecord`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or have wrong types.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "train_issue")?;
        Ok(Self {
            issue: req_str(obj, "issue")?.to_owned(),
            issue_num: opt_u64(obj, "issue_num")?.unwrap_or(0),
            branch: opt_str(obj, "branch")?,
            merge_sha: opt_str(obj, "merge_sha")?,
            adopted: opt_bool(obj, "adopted")?,
            merged_at: opt_str(obj, "merged_at")?.unwrap_or_default(),
        })
    }

    /// Serializes this [`TrainIssueRecord`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("issue_num".to_owned(), JsonValue::from(self.issue_num));
        map.insert("branch".to_owned(), JsonValue::from(self.branch.as_deref()));
        map.insert(
            "merge_sha".to_owned(),
            JsonValue::from(self.merge_sha.as_deref()),
        );
        if let Some(adopted) = self.adopted {
            map.insert("adopted".to_owned(), JsonValue::from(adopted));
        }
        map.insert(
            "merged_at".to_owned(),
            JsonValue::from(self.merged_at.as_str()),
        );
        JsonValue::Object(map)
    }
}

/// Record of a parked task inside `state.parked_tasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedTask {
    /// Canonical issue identifier.
    pub issue: String,
    /// Numeric issue number.
    pub issue_num: u64,
    /// Discovery kind that caused parking.
    pub kind: DiscoveryKind,
    /// Human-readable reason for parking.
    pub reason: String,
    /// Preserved worker branch, if any.
    pub branch: Option<String>,
    /// Preserved worker worktree, if any.
    pub worktree: Option<String>,
    /// Associated discovery ticket ID (e.g. `D-001`).
    pub ticket_id: String,
    /// Timestamp when parked (UTC ISO-8601).
    pub parked_at: String,
}

impl ParkedTask {
    /// Decodes a [`ParkedTask`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "parked_task")?;
        let kind_str = opt_str(obj, "kind")?.unwrap_or_else(|| "blocked".to_owned());
        let kind = DiscoveryKind::parse(&kind_str)?;
        Ok(Self {
            issue: opt_str(obj, "issue")?.unwrap_or_default(),
            issue_num: opt_u64(obj, "issue_num")?.unwrap_or(0),
            kind,
            reason: opt_str(obj, "reason")?.unwrap_or_default(),
            branch: opt_str(obj, "branch")?,
            worktree: opt_str(obj, "worktree")?,
            ticket_id: opt_str(obj, "ticket_id")?.unwrap_or_default(),
            parked_at: opt_str(obj, "parked_at")?.unwrap_or_default(),
        })
    }

    /// Serializes this [`ParkedTask`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("issue_num".to_owned(), JsonValue::from(self.issue_num));
        map.insert("kind".to_owned(), JsonValue::from(self.kind.as_str()));
        map.insert("reason".to_owned(), JsonValue::from(self.reason.as_str()));
        map.insert("branch".to_owned(), JsonValue::from(self.branch.as_deref()));
        map.insert(
            "worktree".to_owned(),
            JsonValue::from(self.worktree.as_deref()),
        );
        map.insert(
            "ticket_id".to_owned(),
            JsonValue::from(self.ticket_id.as_str()),
        );
        map.insert(
            "parked_at".to_owned(),
            JsonValue::from(self.parked_at.as_str()),
        );
        JsonValue::Object(map)
    }
}

/// Whether an ejection hold applies to an already-merged or currently-claimed task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EjectionHoldStatus {
    /// Downstream task was already boarded onto a train.
    Merged,
    /// Downstream task is actively claimed by a worker in this concert.
    Claimed,
}

impl EjectionHoldStatus {
    /// Parses wire status (`"merged"` or `"claimed"`).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidPayload`] for unknown status strings.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        match raw {
            "merged" => Ok(Self::Merged),
            "claimed" => Ok(Self::Claimed),
            other => Err(UsageError::InvalidPayload {
                detail: format!("invalid ejection hold status '{other}'"),
            }),
        }
    }

    /// Returns the wire status string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Claimed => "claimed",
        }
    }
}

/// Durable ejection hold recorded on an impacted downstream task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EjectionHold {
    /// Held canonical issue identifier.
    pub issue: String,
    /// Hold category (`merged` or `claimed`).
    pub status: EjectionHoldStatus,
    /// Ejected prerequisite issue identifiers that triggered this hold.
    pub ejected_prerequisites: Vec<String>,
    /// Human-readable hold reason.
    pub reason: String,
    /// Discovery ticket ID created by the ejection.
    pub ticket_id: String,
    /// Timestamp when the hold was recorded (UTC ISO-8601).
    pub held_at: String,
}

impl EjectionHold {
    /// Decodes an [`EjectionHold`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or malformed.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "ejection_hold")?;
        let status = EjectionHoldStatus::parse(req_str(obj, "status")?)?;
        Ok(Self {
            issue: req_str(obj, "issue")?.to_owned(),
            status,
            ejected_prerequisites: opt_str_vec(obj, "ejected_prerequisites")?,
            reason: opt_str(obj, "reason")?.unwrap_or_default(),
            ticket_id: opt_str(obj, "ticket_id")?.unwrap_or_default(),
            held_at: opt_str(obj, "held_at")?.unwrap_or_default(),
        })
    }

    /// Serializes this [`EjectionHold`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("status".to_owned(), JsonValue::from(self.status.as_str()));
        map.insert(
            "ejected_prerequisites".to_owned(),
            JsonValue::Array(
                self.ejected_prerequisites
                    .iter()
                    .map(|s| JsonValue::from(s.as_str()))
                    .collect(),
            ),
        );
        map.insert("reason".to_owned(), JsonValue::from(self.reason.as_str()));
        map.insert(
            "ticket_id".to_owned(),
            JsonValue::from(self.ticket_id.as_str()),
        );
        map.insert("held_at".to_owned(), JsonValue::from(self.held_at.as_str()));
        JsonValue::Object(map)
    }
}

/// Audit record of an ejected task inside `state.ejected_tasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EjectedTaskRecord {
    /// Canonical issue identifier that was ejected.
    pub issue: String,
    /// Train slug from which the issue was ejected.
    pub train: String,
    /// Original merge commit SHA that was reverted.
    pub merge_sha: String,
    /// Revert commit SHA created on the train.
    pub revert_sha: String,
    /// Operator-supplied ejection reason.
    pub reason: String,
    /// Ejection timestamp (UTC ISO-8601).
    pub ejected_at: String,
    /// Combined impacted downstream tasks (merged + self-concert claimed).
    pub impacted_downstream: Vec<String>,
    /// Impacted downstream tasks that were already merged.
    pub impacted_merged: Vec<String>,
    /// Impacted downstream tasks claimed by this concert.
    pub impacted_claimed: Vec<String>,
    /// Impacted downstream tasks claimed by other concerts (informational).
    pub impacted_foreign_claimed: Vec<String>,
}

impl EjectedTaskRecord {
    /// Decodes an [`EjectedTaskRecord`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or malformed.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "ejected_task")?;
        Ok(Self {
            issue: req_str(obj, "issue")?.to_owned(),
            train: req_str(obj, "train")?.to_owned(),
            merge_sha: req_str(obj, "merge_sha")?.to_owned(),
            revert_sha: req_str(obj, "revert_sha")?.to_owned(),
            reason: opt_str(obj, "reason")?.unwrap_or_default(),
            ejected_at: opt_str(obj, "ejected_at")?.unwrap_or_default(),
            impacted_downstream: opt_str_vec(obj, "impacted_downstream")?,
            impacted_merged: opt_str_vec(obj, "impacted_merged")?,
            impacted_claimed: opt_str_vec(obj, "impacted_claimed")?,
            impacted_foreign_claimed: opt_str_vec(obj, "impacted_foreign_claimed")?,
        })
    }

    /// Serializes this [`EjectedTaskRecord`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("train".to_owned(), JsonValue::from(self.train.as_str()));
        map.insert(
            "merge_sha".to_owned(),
            JsonValue::from(self.merge_sha.as_str()),
        );
        map.insert(
            "revert_sha".to_owned(),
            JsonValue::from(self.revert_sha.as_str()),
        );
        map.insert("reason".to_owned(), JsonValue::from(self.reason.as_str()));
        map.insert(
            "ejected_at".to_owned(),
            JsonValue::from(self.ejected_at.as_str()),
        );
        map.insert(
            "impacted_downstream".to_owned(),
            str_vec_to_json(&self.impacted_downstream),
        );
        map.insert(
            "impacted_merged".to_owned(),
            str_vec_to_json(&self.impacted_merged),
        );
        map.insert(
            "impacted_claimed".to_owned(),
            str_vec_to_json(&self.impacted_claimed),
        );
        map.insert(
            "impacted_foreign_claimed".to_owned(),
            str_vec_to_json(&self.impacted_foreign_claimed),
        );
        JsonValue::Object(map)
    }
}

/// Audit record of a cleared ejection hold inside `state.reconciled_tasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledTaskRecord {
    /// Reconciled canonical issue identifier.
    pub issue: String,
    /// Optional reconciliation note.
    pub reason: Option<String>,
    /// Reconciliation timestamp (UTC ISO-8601).
    pub reconciled_at: String,
}

impl ReconciledTaskRecord {
    /// Decodes a [`ReconciledTaskRecord`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or malformed.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "reconciled_task")?;
        Ok(Self {
            issue: req_str(obj, "issue")?.to_owned(),
            reason: opt_str(obj, "reason")?,
            reconciled_at: opt_str(obj, "reconciled_at")?.unwrap_or_default(),
        })
    }

    /// Serializes this [`ReconciledTaskRecord`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert("issue".to_owned(), JsonValue::from(self.issue.as_str()));
        map.insert("reason".to_owned(), JsonValue::from(self.reason.as_deref()));
        map.insert(
            "reconciled_at".to_owned(),
            JsonValue::from(self.reconciled_at.as_str()),
        );
        JsonValue::Object(map)
    }
}

/// Authoritative `schema_version: 2` concert state persisted at
/// `refs/symphony/concerts/<concert_id>/state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcertState {
    /// Wire schema version (currently `2`).
    pub schema_version: u32,
    /// Concert identifier.
    pub concert_id: ConcertId,
    /// Optional roadmap issue ref.
    pub roadmap: Option<String>,
    /// Single-repository execution scope when declared.
    pub execution_repo: Option<RepoSlug>,
    /// Operator-configured semaphore capacities (`--sem-capacity`).
    pub sem_capacities: BTreeMap<String, u64>,
    /// Base directory for managed worktrees.
    pub worktrees_dir: String,
    /// Optional Git remote name for cross-clone coordination.
    pub remote: Option<String>,
    /// Base branch (e.g. `main`).
    pub base_branch: String,
    /// Optional operator-configured pre-boarding verification command (`init --verify-cmd`).
    pub verify_cmd: Option<String>,
    /// Monotonically increasing state transition counter.
    pub epoch: u64,
    /// Concert creation timestamp (UTC ISO-8601).
    pub created_at: String,
    /// Last state mutation timestamp (UTC ISO-8601).
    pub updated_at: String,
    /// Currently boarding integration train.
    pub active_train: TrainInfo,
    /// Flipped trains awaiting landing.
    pub in_flight_trains: Vec<TrainInfo>,
    /// Trains marked landed on the base branch.
    pub landed_trains: Vec<TrainInfo>,
    /// Canonical issue IDs currently considered merged in this concert.
    pub merged_tasks: Vec<String>,
    /// Parked tasks keyed by canonical issue ID.
    pub parked_tasks: BTreeMap<String, ParkedTask>,
    /// Durable ejection holds keyed by canonical issue ID.
    pub ejection_holds: BTreeMap<String, EjectionHold>,
    /// History of reconciled ejection holds.
    pub reconciled_tasks: Vec<ReconciledTaskRecord>,
    /// Per-train boarding ledger keyed by train slug string.
    pub train_issues: BTreeMap<String, Vec<TrainIssueRecord>>,
    /// Append-only per-train commit-SHA-bound review attestations keyed by train slug string.
    pub train_reviews: BTreeMap<String, Vec<TrainReviewRecord>>,
    /// History of ejected tasks.
    pub ejected_tasks: Vec<EjectedTaskRecord>,
    /// Optional persisted hard train boarding limits (`None` in legacy concert states).
    pub train_limits: Option<TrainLimits>,
    /// Optional persisted review gate policy (`None` in legacy concert states; defaults fail-closed
    /// to requiring a current `READY` attestation from `baker-street`).
    pub review_policy: Option<ReviewPolicy>,
}

impl ConcertState {
    /// Parses a [`ConcertState`] directly from a JSON string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if the JSON is malformed or violates the concert state schema.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let value = parse_json(raw)?;
        Self::from_json(&value)
    }

    /// Decodes a [`ConcertState`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or invalid.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "concert_state")?;
        let schema_version_u64 =
            opt_u64(obj, "schema_version")?.unwrap_or(u64::from(SCHEMA_VERSION));
        let schema_version =
            u32::try_from(schema_version_u64).map_err(|_| UsageError::InvalidPayload {
                detail: format!("invalid schema_version '{schema_version_u64}'"),
            })?;
        let concert_id = ConcertId::parse(req_str(obj, "concert_id")?)?;
        let execution_repo = match opt_str(obj, "execution_repo")? {
            Some(r) if !r.is_empty() => Some(RepoSlug::parse(&r)?),
            _ => None,
        };
        let active_train = TrainInfo::from_json(req_field(obj, "active_train")?)?;
        let train_limits = match obj.get("train_limits") {
            None | Some(JsonValue::Null) => None,
            Some(val) => Some(TrainLimits::from_json(val)?),
        };
        let review_policy = match obj.get("review_policy") {
            None | Some(JsonValue::Null) => None,
            Some(val) => Some(ReviewPolicy::from_json(val)?),
        };

        Ok(Self {
            schema_version,
            concert_id,
            roadmap: opt_non_empty_str(obj, "roadmap")?,
            execution_repo,
            sem_capacities: parse_u64_map(obj.get("sem_capacities"))?,
            worktrees_dir: opt_str(obj, "worktrees_dir")?.unwrap_or_default(),
            remote: opt_non_empty_str(obj, "remote")?,
            base_branch: opt_str(obj, "base_branch")?.unwrap_or_default(),
            verify_cmd: opt_non_empty_str(obj, "verify_cmd")?,
            epoch: opt_u64(obj, "epoch")?.unwrap_or(0),
            created_at: opt_str(obj, "created_at")?.unwrap_or_default(),
            updated_at: opt_str(obj, "updated_at")?.unwrap_or_default(),
            active_train,
            in_flight_trains: parse_vec(obj.get("in_flight_trains"), TrainInfo::from_json)?,
            landed_trains: parse_vec(obj.get("landed_trains"), TrainInfo::from_json)?,
            merged_tasks: opt_str_vec(obj, "merged_tasks")?,
            parked_tasks: parse_map(obj.get("parked_tasks"), ParkedTask::from_json)?,
            ejection_holds: parse_map(obj.get("ejection_holds"), EjectionHold::from_json)?,
            reconciled_tasks: parse_vec(
                obj.get("reconciled_tasks"),
                ReconciledTaskRecord::from_json,
            )?,
            train_issues: parse_train_issues_map(obj.get("train_issues"))?,
            train_reviews: parse_train_reviews_map(obj.get("train_reviews"))?,
            ejected_tasks: parse_vec(obj.get("ejected_tasks"), EjectedTaskRecord::from_json)?,
            train_limits,
            review_policy,
        })
    }

    /// Returns the effective train limits for this concert, falling back to
    /// [`TrainLimits::default`] (`max_issues: 5`, `max_files: None`, `max_lines: None`,
    /// `max_in_flight_trains: 1`) for legacy concert states without a persisted `train_limits`.
    pub fn effective_train_limits(&self) -> TrainLimits {
        self.train_limits.unwrap_or_default()
    }

    /// Returns the effective review gate policy for this concert, failing closed to
    /// [`ReviewPolicy::default`] (`enabled: true`, `required_reviewers: ["baker-street"]`) when
    /// absent in legacy concert states.
    pub fn effective_review_policy(&self) -> ReviewPolicy {
        self.review_policy.clone().unwrap_or_default()
    }

    /// Returns the configured maximum number of unlanded in-flight trains before `flip-train`
    /// backpressure refuses departure (defaults to `1` for legacy concert states).
    pub fn max_in_flight_trains(&self) -> usize {
        usize::try_from(self.effective_train_limits().max_in_flight_trains).unwrap_or(usize::MAX)
    }
    /// Serializes this [`ConcertState`] into a wire-compatible [`JsonValue`].
    #[allow(
        clippy::too_many_lines,
        reason = "direct wire schema serialization for ConcertState fields"
    )]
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
            JsonValue::from(self.execution_repo.as_ref().map(RepoSlug::as_str)),
        );
        map.insert(
            "sem_capacities".to_owned(),
            u64_map_to_json(&self.sem_capacities),
        );
        map.insert(
            "worktrees_dir".to_owned(),
            JsonValue::from(self.worktrees_dir.as_str()),
        );
        map.insert("remote".to_owned(), JsonValue::from(self.remote.as_deref()));
        map.insert(
            "base_branch".to_owned(),
            JsonValue::from(self.base_branch.as_str()),
        );
        if let Some(verify_cmd) = &self.verify_cmd {
            map.insert(
                "verify_cmd".to_owned(),
                JsonValue::from(verify_cmd.as_str()),
            );
        }
        map.insert("epoch".to_owned(), JsonValue::from(self.epoch));
        map.insert(
            "created_at".to_owned(),
            JsonValue::from(self.created_at.as_str()),
        );
        map.insert(
            "updated_at".to_owned(),
            JsonValue::from(self.updated_at.as_str()),
        );
        map.insert("active_train".to_owned(), self.active_train.to_json());
        self.insert_collections_json(&mut map);
        JsonValue::Object(map)
    }

    fn insert_collections_json(&self, map: &mut JsonObject) {
        map.insert(
            "in_flight_trains".to_owned(),
            JsonValue::Array(
                self.in_flight_trains
                    .iter()
                    .map(TrainInfo::to_json)
                    .collect(),
            ),
        );
        map.insert(
            "landed_trains".to_owned(),
            JsonValue::Array(self.landed_trains.iter().map(TrainInfo::to_json).collect()),
        );
        map.insert(
            "merged_tasks".to_owned(),
            str_vec_to_json(&self.merged_tasks),
        );
        map.insert(
            "parked_tasks".to_owned(),
            map_to_json(&self.parked_tasks, ParkedTask::to_json),
        );
        map.insert(
            "ejection_holds".to_owned(),
            map_to_json(&self.ejection_holds, EjectionHold::to_json),
        );
        map.insert(
            "reconciled_tasks".to_owned(),
            vec_to_json(&self.reconciled_tasks, ReconciledTaskRecord::to_json),
        );
        map.insert(
            "train_issues".to_owned(),
            train_issues_to_json(&self.train_issues),
        );
        map.insert(
            "train_reviews".to_owned(),
            train_reviews_to_json(&self.train_reviews),
        );
        map.insert(
            "ejected_tasks".to_owned(),
            vec_to_json(&self.ejected_tasks, EjectedTaskRecord::to_json),
        );
        if let Some(train_limits) = &self.train_limits {
            map.insert("train_limits".to_owned(), train_limits.to_json());
        }
        if let Some(review_policy) = &self.review_policy {
            map.insert("review_policy".to_owned(), review_policy.to_json());
        }
    }

    /// Serializes this [`ConcertState`] to pretty-printed JSON.
    pub fn to_json_pretty(&self) -> String {
        self.to_json().to_pretty_string()
    }
}

fn vec_to_json<T>(items: &[T], encode: fn(&T) -> JsonValue) -> JsonValue {
    JsonValue::Array(items.iter().map(encode).collect())
}

fn map_to_json<T>(map: &BTreeMap<String, T>, encode: fn(&T) -> JsonValue) -> JsonValue {
    JsonValue::Object(map.iter().map(|(k, v)| (k.clone(), encode(v))).collect())
}

fn train_issues_to_json(train_issues: &BTreeMap<String, Vec<TrainIssueRecord>>) -> JsonValue {
    JsonValue::Object(
        train_issues
            .iter()
            .map(|(slug, records)| {
                (
                    slug.clone(),
                    JsonValue::Array(records.iter().map(TrainIssueRecord::to_json).collect()),
                )
            })
            .collect(),
    )
}

pub(crate) fn req_object<'a>(
    value: &'a JsonValue,
    context: &str,
) -> Result<&'a JsonObject, UsageError> {
    value.as_object().ok_or_else(|| UsageError::InvalidPayload {
        detail: format!("expected JSON object for {context}"),
    })
}

pub(crate) fn req_field<'a>(obj: &'a JsonObject, key: &str) -> Result<&'a JsonValue, UsageError> {
    obj.get(key).ok_or_else(|| UsageError::InvalidPayload {
        detail: format!("missing required field '{key}'"),
    })
}

pub(crate) fn req_str<'a>(obj: &'a JsonObject, key: &str) -> Result<&'a str, UsageError> {
    req_field(obj, key)?
        .as_str()
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: format!("field '{key}' must be a string"),
        })
}

pub(crate) fn opt_str(obj: &JsonObject, key: &str) -> Result<Option<String>, UsageError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: format!("field '{key}' must be a string or null"),
        }),
    }
}

pub(crate) fn opt_non_empty_str(obj: &JsonObject, key: &str) -> Result<Option<String>, UsageError> {
    Ok(opt_str(obj, key)?.filter(|s| !s.is_empty()))
}

pub(crate) fn opt_bool(obj: &JsonObject, key: &str) -> Result<Option<bool>, UsageError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: format!("field '{key}' must be a boolean or null"),
        }),
    }
}

pub(crate) fn opt_u64(obj: &JsonObject, key: &str) -> Result<Option<u64>, UsageError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(val) => val
            .as_u64()
            .map(Some)
            .ok_or_else(|| UsageError::InvalidPayload {
                detail: format!("field '{key}' must be a non-negative integer or null"),
            }),
    }
}

pub(crate) fn opt_str_vec(obj: &JsonObject, key: &str) -> Result<Vec<String>, UsageError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(Vec::new()),
        Some(JsonValue::Array(arr)) => arr
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| UsageError::InvalidPayload {
                        detail: format!("array '{key}' must contain only strings"),
                    })
            })
            .collect(),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: format!("field '{key}' must be an array of strings"),
        }),
    }
}

pub(crate) fn str_vec_to_json(items: &[String]) -> JsonValue {
    JsonValue::Array(items.iter().map(|s| JsonValue::from(s.as_str())).collect())
}

pub(crate) fn parse_u64_map(
    value: Option<&JsonValue>,
) -> Result<BTreeMap<String, u64>, UsageError> {
    match value {
        None | Some(JsonValue::Null) => Ok(BTreeMap::new()),
        Some(JsonValue::Object(map)) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let num = v.as_u64().ok_or_else(|| UsageError::InvalidPayload {
                    detail: format!("capacity for '{k}' must be a non-negative integer"),
                })?;
                out.insert(k.clone(), num);
            }
            Ok(out)
        }
        Some(_) => Err(UsageError::InvalidPayload {
            detail: "sem_capacities must be a JSON object".to_owned(),
        }),
    }
}

pub(crate) fn u64_map_to_json(map: &BTreeMap<String, u64>) -> JsonValue {
    JsonValue::Object(
        map.iter()
            .map(|(k, v)| (k.clone(), JsonValue::from(*v)))
            .collect(),
    )
}

fn parse_vec<T>(
    value: Option<&JsonValue>,
    decode: fn(&JsonValue) -> Result<T, UsageError>,
) -> Result<Vec<T>, UsageError> {
    match value {
        None | Some(JsonValue::Null) => Ok(Vec::new()),
        Some(JsonValue::Array(arr)) => arr.iter().map(decode).collect(),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: "expected JSON array".to_owned(),
        }),
    }
}

fn parse_map<T>(
    value: Option<&JsonValue>,
    decode: fn(&JsonValue) -> Result<T, UsageError>,
) -> Result<BTreeMap<String, T>, UsageError> {
    match value {
        None | Some(JsonValue::Null) => Ok(BTreeMap::new()),
        Some(JsonValue::Object(obj)) => {
            let mut out = BTreeMap::new();
            for (k, v) in obj {
                out.insert(k.clone(), decode(v)?);
            }
            Ok(out)
        }
        Some(_) => Err(UsageError::InvalidPayload {
            detail: "expected JSON object map".to_owned(),
        }),
    }
}

fn parse_train_issues_map(
    value: Option<&JsonValue>,
) -> Result<BTreeMap<String, Vec<TrainIssueRecord>>, UsageError> {
    match value {
        None | Some(JsonValue::Null) => Ok(BTreeMap::new()),
        Some(JsonValue::Object(obj)) => {
            let mut out = BTreeMap::new();
            for (slug, list) in obj {
                out.insert(
                    slug.clone(),
                    parse_vec(Some(list), TrainIssueRecord::from_json)?,
                );
            }
            Ok(out)
        }
        Some(_) => Err(UsageError::InvalidPayload {
            detail: "train_issues must be a JSON object".to_owned(),
        }),
    }
}
