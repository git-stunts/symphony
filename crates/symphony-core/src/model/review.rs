//! Commit-SHA-bound train review attestation models and wire JSON codecs.

use std::collections::BTreeMap;
use std::fmt;

use crate::error::{DomainError, UsageError};
use crate::json::{JsonObject, JsonValue};
use crate::model::identifiers::Oid;
use crate::model::state::{opt_non_empty_str, opt_str, req_object, req_str};

/// Canonical Baker Street review verdict for a train review attestation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReviewVerdict {
    /// Train HEAD is approved and ready to land.
    Ready,
    /// Reviewer requires changes before landing.
    ChangesRequired,
    /// Further investigation is required before a landing decision.
    InvestigationRequired,
    /// Train is blocked from landing.
    Blocked,
}

impl ReviewVerdict {
    /// Parses one of the four canonical Baker Street verdict strings (`READY`,
    /// `CHANGES_REQUIRED`, `INVESTIGATION_REQUIRED`, `BLOCKED`).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::InvalidReviewVerdict`] (exit 1) for any other string.
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw {
            "READY" => Ok(Self::Ready),
            "CHANGES_REQUIRED" => Ok(Self::ChangesRequired),
            "INVESTIGATION_REQUIRED" => Ok(Self::InvestigationRequired),
            "BLOCKED" => Ok(Self::Blocked),
            other => Err(DomainError::InvalidReviewVerdict {
                value: other.to_owned(),
            }),
        }
    }

    /// Returns the canonical wire verdict string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::ChangesRequired => "CHANGES_REQUIRED",
            Self::InvestigationRequired => "INVESTIGATION_REQUIRED",
            Self::Blocked => "BLOCKED",
        }
    }
}

impl fmt::Display for ReviewVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Commit-SHA-bound review attestation persisted in `state.train_reviews[slug]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainReviewRecord {
    /// Reviewer identifier (for example `baker-street`).
    pub reviewer: String,
    /// Canonical Baker Street review verdict.
    pub verdict: ReviewVerdict,
    /// Full resolved commit OID (SHA-1 or SHA-256) bound to this attestation.
    pub sha: Oid,
    /// Optional evidence reference (URL, receipt path, or comment link).
    pub evidence: Option<String>,
    /// Timestamp when the review attestation was recorded (UTC ISO-8601).
    pub recorded_at: String,
}

impl TrainReviewRecord {
    /// Decodes a [`TrainReviewRecord`] from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are missing or malformed.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let obj = req_object(value, "train_review")?;
        let reviewer = req_str(obj, "reviewer")?;
        if reviewer.trim().is_empty() {
            return Err(UsageError::InvalidPayload {
                detail: "field 'reviewer' must not be empty".to_owned(),
            });
        }
        let verdict_raw = req_str(obj, "verdict")?;
        let verdict =
            ReviewVerdict::parse(verdict_raw).map_err(|err| UsageError::InvalidPayload {
                detail: err.to_string(),
            })?;
        let sha = Oid::parse(req_str(obj, "sha")?)?;
        let evidence = opt_non_empty_str(obj, "evidence")?;
        let recorded_at = opt_str(obj, "recorded_at")?.unwrap_or_default();
        Ok(Self {
            reviewer: reviewer.to_owned(),
            verdict,
            sha,
            evidence,
            recorded_at,
        })
    }

    /// Serializes this [`TrainReviewRecord`] to wire-compatible JSON.
    pub fn to_json(&self) -> JsonValue {
        let mut map = JsonObject::new();
        map.insert(
            "reviewer".to_owned(),
            JsonValue::from(self.reviewer.as_str()),
        );
        map.insert("verdict".to_owned(), JsonValue::from(self.verdict.as_str()));
        map.insert("sha".to_owned(), JsonValue::from(self.sha.as_str()));
        map.insert(
            "evidence".to_owned(),
            JsonValue::from(self.evidence.as_deref()),
        );
        map.insert(
            "recorded_at".to_owned(),
            JsonValue::from(self.recorded_at.as_str()),
        );
        JsonValue::Object(map)
    }
}

/// Live review status computed for a train against its current branch HEAD OID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainReviewStatus {
    /// Most recent review attestation recorded for the train, if any.
    pub latest_review: Option<TrainReviewRecord>,
    /// `true` iff `latest_review.sha` matches the live `refs/heads/<branch>` commit OID.
    pub review_current: bool,
}

pub(crate) fn parse_train_reviews_map(
    value: Option<&JsonValue>,
) -> Result<BTreeMap<String, Vec<TrainReviewRecord>>, UsageError> {
    match value {
        None | Some(JsonValue::Null) => Ok(BTreeMap::new()),
        Some(JsonValue::Object(obj)) => {
            let mut out = BTreeMap::new();
            for (slug, list_val) in obj {
                let records = match list_val {
                    JsonValue::Null => Vec::new(),
                    JsonValue::Array(arr) => arr
                        .iter()
                        .map(TrainReviewRecord::from_json)
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => {
                        return Err(UsageError::InvalidPayload {
                            detail: format!("train_reviews['{slug}'] must be a JSON array"),
                        });
                    }
                };
                out.insert(slug.clone(), records);
            }
            Ok(out)
        }
        Some(_) => Err(UsageError::InvalidPayload {
            detail: "train_reviews must be a JSON object".to_owned(),
        }),
    }
}

pub(crate) fn train_reviews_to_json(
    train_reviews: &BTreeMap<String, Vec<TrainReviewRecord>>,
) -> JsonValue {
    JsonValue::Object(
        train_reviews
            .iter()
            .map(|(slug, records)| {
                (
                    slug.clone(),
                    JsonValue::Array(records.iter().map(TrainReviewRecord::to_json).collect()),
                )
            })
            .collect(),
    )
}
