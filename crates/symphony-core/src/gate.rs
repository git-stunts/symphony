//! Pure departing-train release gate evaluation (`git symphony check-gate`) and shared
//! PR gate snapshot normalization (used for both offline `--pr-gate-json` fixtures and live
//! `gh api graphql` responses).

use std::collections::BTreeSet;

use crate::error::UsageError;
use crate::json::{JsonObject, JsonValue, parse_json};
use crate::model::identifiers::normalize_issue_key;
use crate::model::{ConcertState, Oid, ReviewVerdict, TrainInfo, TrainSlug};

/// Default required reviewer when `--require-reviewer` is omitted.
pub const DEFAULT_REQUIRED_REVIEWER: &str = "baker-street";

/// Normalized CI check rollup status for a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrCiStatus {
    /// All required CI checks passed (`passing` / `SUCCESS`).
    Passing,
    /// One or more CI checks are still pending (`pending` / `PENDING` / `EXPECTED`).
    Pending,
    /// One or more CI checks failed (`failed` / `FAILURE` / `ERROR` / etc.).
    Failed(String),
    /// CI check status is missing or unavailable (fail closed).
    Missing,
}

impl PrCiStatus {
    /// Parses a normalized or GitHub GraphQL CI status string.
    ///
    /// Unknown status strings fail closed with [`UsageError::InvalidPayload`] rather than
    /// defaulting to passing.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidPayload`] for unrecognized status strings.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "passing" | "passed" | "green" | "success" => Ok(Self::Passing),
            "pending" | "in_progress" | "queued" | "expected" => Ok(Self::Pending),
            "failed" | "failure" | "failing" | "red" | "error" | "cancelled" | "timed_out"
            | "action_required" | "startup_failure" => Ok(Self::Failed(trimmed.to_owned())),
            "missing" | "none" | "unknown" => Ok(Self::Missing),
            _ => Err(UsageError::InvalidPayload {
                detail: format!("unrecognized PR CI status '{trimmed}'"),
            }),
        }
    }
}

/// Normalized pull-request gate snapshot parsed from `--pr-gate-json` or live `gh api graphql`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrGateSnapshot {
    /// Pull request head commit OID.
    pub head_sha: Oid,
    /// Normalized CI check status.
    pub ci_status: PrCiStatus,
    /// Number of unresolved review threads on the PR.
    pub unresolved_threads: u64,
    /// Optional GitHub review decision (`APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED`).
    pub review_decision: Option<String>,
    /// Whether any active reviewer currently has a `CHANGES_REQUESTED` review.
    pub changes_requested: bool,
    /// Whether an admin or branch-protection bypass flag was observed.
    pub admin_bypass: bool,
}

impl PrGateSnapshot {
    /// Parses a [`PrGateSnapshot`] from raw JSON text (either the normalized flat schema or a
    /// live GitHub GraphQL `data.repository.pullRequest` response).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if the JSON is malformed or missing required fields.
    pub fn from_json_str(raw: &str) -> Result<Self, UsageError> {
        let val = parse_json(raw)?;
        Self::from_json(&val)
    }

    /// Decodes a [`PrGateSnapshot`] from a parsed [`JsonValue`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError`] if required fields are absent, truncated (`hasNextPage: true`), or
    /// have invalid types.
    pub fn from_json(value: &JsonValue) -> Result<Self, UsageError> {
        let root = value
            .as_object()
            .ok_or_else(|| UsageError::InvalidPayload {
                detail: "PR gate JSON must be a JSON object".to_owned(),
            })?;

        if let Some(data_val) = root.get("data") {
            return parse_graphql_pr(data_val);
        }
        if let Some(pr_val) = root.get("pullRequest") {
            return parse_graphql_pr_object(pr_val);
        }
        parse_flat_pr_snapshot(root)
    }
}

fn parse_flat_pr_snapshot(obj: &JsonObject) -> Result<PrGateSnapshot, UsageError> {
    let head_raw = obj
        .get("head_sha")
        .or_else(|| obj.get("headRefOid"))
        .or_else(|| obj.get("head_oid"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "PR gate JSON missing required string field 'head_sha'".to_owned(),
        })?;
    let head_sha = Oid::parse(head_raw)?;

    let ci_raw = obj
        .get("ci")
        .or_else(|| obj.get("ci_status"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "PR gate JSON missing required string field 'ci'".to_owned(),
        })?;
    let ci_status = PrCiStatus::parse(ci_raw)?;

    let unresolved_threads = obj
        .get("unresolved_threads")
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "PR gate JSON missing required non-negative integer field 'unresolved_threads'"
                .to_owned(),
        })?;

    let review_decision = parse_opt_string(obj, "review_decision", Some("reviewDecision"))?;
    let changes_requested_flag = parse_opt_bool(obj, "changes_requested")?;
    let changes_requested = changes_requested_flag
        || review_decision
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("CHANGES_REQUESTED"));
    let admin_bypass = parse_opt_bool(obj, "admin_bypass")?;

    Ok(PrGateSnapshot {
        head_sha,
        ci_status,
        unresolved_threads,
        review_decision,
        changes_requested,
        admin_bypass,
    })
}

fn parse_graphql_pr(data_val: &JsonValue) -> Result<PrGateSnapshot, UsageError> {
    let data = data_val
        .as_object()
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL response 'data' must be an object".to_owned(),
        })?;
    let repo = data
        .get("repository")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL response missing 'data.repository'".to_owned(),
        })?;
    let pr_val = repo
        .get("pullRequest")
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL response missing 'data.repository.pullRequest'".to_owned(),
        })?;
    if pr_val.is_null() {
        return Err(UsageError::InvalidPayload {
            detail: "pull request not found in GraphQL response".to_owned(),
        });
    }
    parse_graphql_pr_object(pr_val)
}

fn parse_graphql_pr_object(pr_val: &JsonValue) -> Result<PrGateSnapshot, UsageError> {
    let pr = pr_val
        .as_object()
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL 'pullRequest' must be an object".to_owned(),
        })?;

    let head_raw = pr
        .get("headRefOid")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL pullRequest missing string 'headRefOid'".to_owned(),
        })?;
    let head_sha = Oid::parse(head_raw)?;

    let ci_status = parse_graphql_ci_status(pr)?;
    let unresolved_threads = parse_graphql_unresolved_threads(pr)?;
    let review_decision = parse_opt_string(pr, "reviewDecision", None)?;
    let latest_changes_requested = parse_graphql_changes_requested(pr)?;
    let changes_requested = latest_changes_requested
        || review_decision
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("CHANGES_REQUESTED"));
    let admin_bypass = parse_opt_bool(pr, "admin_bypass")?;

    Ok(PrGateSnapshot {
        head_sha,
        ci_status,
        unresolved_threads,
        review_decision,
        changes_requested,
        admin_bypass,
    })
}

fn parse_graphql_ci_status(pr: &JsonObject) -> Result<PrCiStatus, UsageError> {
    let nodes = pr
        .get("commits")
        .and_then(JsonValue::as_object)
        .and_then(|c| c.get("nodes"))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL pullRequest missing 'commits.nodes'".to_owned(),
        })?;
    let Some(last_commit) = nodes.last().and_then(JsonValue::as_object) else {
        return Ok(PrCiStatus::Missing);
    };
    let rollup = last_commit
        .get("commit")
        .and_then(JsonValue::as_object)
        .and_then(|c| c.get("statusCheckRollup"));
    match rollup {
        None | Some(JsonValue::Null) => Ok(PrCiStatus::Missing),
        Some(val) => {
            let state = val
                .as_object()
                .and_then(|r| r.get("state"))
                .and_then(JsonValue::as_str)
                .ok_or_else(|| UsageError::InvalidPayload {
                    detail: "GraphQL statusCheckRollup missing string 'state'".to_owned(),
                })?;
            PrCiStatus::parse(state)
        }
    }
}

fn require_complete_graphql_page(
    connection: &JsonObject,
    field_name: &str,
) -> Result<(), UsageError> {
    let page_info = connection
        .get("pageInfo")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: format!("GraphQL {field_name} missing object 'pageInfo'"),
        })?;
    let has_next_page = page_info
        .get("hasNextPage")
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: format!("GraphQL {field_name}.pageInfo missing boolean 'hasNextPage'"),
        })?;
    if has_next_page {
        return Err(UsageError::InvalidPayload {
            detail: format!(
                "GraphQL {field_name} page truncated (hasNextPage=true); refusing incomplete results"
            ),
        });
    }
    Ok(())
}

fn parse_graphql_unresolved_threads(pr: &JsonObject) -> Result<u64, UsageError> {
    let threads = pr
        .get("reviewThreads")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL pullRequest missing 'reviewThreads'".to_owned(),
        })?;
    require_complete_graphql_page(threads, "reviewThreads")?;
    let nodes = threads
        .get("nodes")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL reviewThreads missing 'nodes' array".to_owned(),
        })?;
    let mut unresolved: u64 = 0;
    for node in nodes {
        let obj = node.as_object().ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL reviewThreads node must be an object".to_owned(),
        })?;
        let is_resolved = obj
            .get("isResolved")
            .and_then(JsonValue::as_bool)
            .ok_or_else(|| UsageError::InvalidPayload {
                detail: "GraphQL reviewThreads node missing boolean 'isResolved'".to_owned(),
            })?;
        if !is_resolved {
            unresolved = unresolved.saturating_add(1);
        }
    }
    Ok(unresolved)
}

fn parse_graphql_changes_requested(pr: &JsonObject) -> Result<bool, UsageError> {
    let Some(reviews_val) = pr.get("latestReviews") else {
        return Ok(false);
    };
    let reviews = reviews_val
        .as_object()
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL 'latestReviews' must be an object".to_owned(),
        })?;
    require_complete_graphql_page(reviews, "latestReviews")?;
    let nodes = reviews
        .get("nodes")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL latestReviews missing 'nodes' array".to_owned(),
        })?;
    let mut changes_requested = false;
    for node in nodes {
        let obj = node.as_object().ok_or_else(|| UsageError::InvalidPayload {
            detail: "GraphQL latestReviews node must be an object".to_owned(),
        })?;
        let state = obj
            .get("state")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| UsageError::InvalidPayload {
                detail: "GraphQL latestReviews node missing string 'state'".to_owned(),
            })?;
        match state.trim().to_ascii_uppercase().as_str() {
            "CHANGES_REQUESTED" => changes_requested = true,
            "APPROVED" | "COMMENTED" | "DISMISSED" | "PENDING" => {}
            other => {
                return Err(UsageError::InvalidPayload {
                    detail: format!("unrecognized GraphQL review state '{other}'"),
                });
            }
        }
    }
    Ok(changes_requested)
}

fn parse_opt_string(
    obj: &JsonObject,
    primary: &str,
    fallback: Option<&str>,
) -> Result<Option<String>, UsageError> {
    let raw = obj
        .get(primary)
        .or_else(|| fallback.and_then(|k| obj.get(k)));
    match raw {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(s)) if s.trim().is_empty() => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: format!("field '{primary}' must be a string or null"),
        }),
    }
}

fn parse_opt_bool(obj: &JsonObject, key: &str) -> Result<bool, UsageError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(false),
        Some(JsonValue::Bool(b)) => Ok(*b),
        Some(_) => Err(UsageError::InvalidPayload {
            detail: format!("field '{key}' must be a boolean or null"),
        }),
    }
}

/// One structured refusal reason emitted by [`evaluate_train_gate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRefusal {
    /// Stable machine-readable refusal code (e.g. `train_empty`, `review_stale`).
    pub code: String,
    /// Human-readable explanation naming the exact blocker.
    pub message: String,
}

impl GateRefusal {
    /// Creates a new [`GateRefusal`].
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Serializes this refusal to wire JSON (`{ "code": ..., "message": ... }`).
    pub fn to_json(&self) -> JsonValue {
        let mut obj = JsonObject::new();
        obj.insert(String::from("code"), JsonValue::from(self.code.as_str()));
        obj.insert(
            String::from("message"),
            JsonValue::from(self.message.as_str()),
        );
        JsonValue::Object(obj)
    }
}

/// Complete deterministic gate evaluation report returned by [`evaluate_train_gate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainGateReport {
    /// Concert identifier.
    pub concert_id: String,
    /// Normalized train slug evaluated.
    pub train: String,
    /// Train branch name when the train exists in concert state.
    pub train_branch: Option<String>,
    /// Live train branch HEAD commit OID when resolvable.
    pub head_sha: Option<Oid>,
    /// `true` iff `refusals` is empty.
    pub ok: bool,
    /// Required reviewer identifiers evaluated in deterministic order.
    pub required_reviewers: Vec<String>,
    /// Whether optional PR gate checks were evaluated.
    pub pr_checked: bool,
    /// Ordered list of every failing gate condition.
    pub refusals: Vec<GateRefusal>,
}

impl TrainGateReport {
    /// Serializes this report to machine-readable JSON for `check-gate --json`.
    pub fn to_json(&self) -> JsonValue {
        let mut obj = JsonObject::new();
        obj.insert(String::from("event"), JsonValue::from("check-gate"));
        obj.insert(
            String::from("concert_id"),
            JsonValue::from(self.concert_id.as_str()),
        );
        obj.insert(String::from("train"), JsonValue::from(self.train.as_str()));
        obj.insert(
            String::from("train_branch"),
            JsonValue::from(self.train_branch.as_deref()),
        );
        obj.insert(
            String::from("head_sha"),
            JsonValue::from(self.head_sha.as_ref().map(Oid::as_str)),
        );
        obj.insert(String::from("ok"), JsonValue::from(self.ok));
        obj.insert(
            String::from("required_reviewers"),
            JsonValue::Array(
                self.required_reviewers
                    .iter()
                    .map(|r| JsonValue::from(r.as_str()))
                    .collect(),
            ),
        );
        obj.insert(String::from("pr_checked"), JsonValue::from(self.pr_checked));
        obj.insert(
            String::from("refusals"),
            JsonValue::Array(self.refusals.iter().map(GateRefusal::to_json).collect()),
        );
        JsonValue::Object(obj)
    }
}

/// Evaluates all release gate conditions for `train_slug` in deterministic order, collecting
/// every refusal reason rather than stopping at the first failure.
pub fn evaluate_train_gate(
    state: &ConcertState,
    train_slug: &TrainSlug,
    live_head_sha: Option<&Oid>,
    required_reviewers: &[String],
    pr_gate: Option<&PrGateSnapshot>,
) -> TrainGateReport {
    let effective_reviewers = resolve_effective_required_reviewers(state, required_reviewers);
    let mut refusals = Vec::new();

    let train_lookup = locate_train_for_gate(state, train_slug);
    let train_info = match train_lookup {
        TrainGateLookup::Reviewable(info) => Some(info),
        TrainGateLookup::AlreadyLanded(info) => {
            refusals.push(GateRefusal::new(
                "train_already_landed",
                format!(
                    "train '{}' is already marked landed in concert '{}'",
                    train_slug.as_str(),
                    state.concert_id.as_str()
                ),
            ));
            return build_report(
                state,
                train_slug,
                Some(info.branch),
                live_head_sha.cloned(),
                effective_reviewers,
                pr_gate.is_some(),
                refusals,
            );
        }
        TrainGateLookup::NotFound => {
            refusals.push(GateRefusal::new(
                "train_not_found",
                format!(
                    "train '{}' not found in concert '{}'",
                    train_slug.as_str(),
                    state.concert_id.as_str()
                ),
            ));
            return build_report(
                state,
                train_slug,
                None,
                None,
                effective_reviewers,
                pr_gate.is_some(),
                refusals,
            );
        }
    };

    let train_branch = train_info.as_ref().map(|t| t.branch.clone());

    if live_head_sha.is_none()
        && let Some(branch) = &train_branch
    {
        refusals.push(GateRefusal::new(
            "train_branch_missing",
            format!("train branch '{branch}' (refs/heads/{branch}) does not exist"),
        ));
    }

    check_boarded_and_holds(state, train_slug, &mut refusals);
    check_required_reviews(
        state,
        train_slug,
        live_head_sha,
        &effective_reviewers,
        &mut refusals,
    );
    if let Some(pr) = pr_gate {
        check_pr_gate(train_slug, live_head_sha, pr, &mut refusals);
    }

    build_report(
        state,
        train_slug,
        train_branch,
        live_head_sha.cloned(),
        effective_reviewers,
        pr_gate.is_some(),
        refusals,
    )
}

enum TrainGateLookup {
    Reviewable(TrainInfo),
    AlreadyLanded(TrainInfo),
    NotFound,
}

fn locate_train_for_gate(state: &ConcertState, slug: &TrainSlug) -> TrainGateLookup {
    if let Some(landed) = state.landed_trains.iter().find(|t| t.slug == *slug) {
        return TrainGateLookup::AlreadyLanded(landed.clone());
    }
    if state.active_train.slug == *slug {
        return TrainGateLookup::Reviewable(state.active_train.clone());
    }
    if let Some(inflight) = state.in_flight_trains.iter().find(|t| t.slug == *slug) {
        return TrainGateLookup::Reviewable(inflight.clone());
    }
    TrainGateLookup::NotFound
}

fn resolve_effective_required_reviewers(
    state: &ConcertState,
    cli_required_reviewers: &[String],
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let policy = state.effective_review_policy();
    if policy.enabled {
        for item in &policy.required_reviewers {
            let trimmed = item.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        }
    }
    for item in cli_required_reviewers {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn check_boarded_and_holds(
    state: &ConcertState,
    train_slug: &TrainSlug,
    refusals: &mut Vec<GateRefusal>,
) {
    let boarded = state.train_issues.get(train_slug.as_str());
    let Some(entries) = boarded.filter(|list| !list.is_empty()) else {
        refusals.push(GateRefusal::new(
            "train_empty",
            format!("train '{}' has no boarded issues", train_slug.as_str()),
        ));
        return;
    };

    let mut held_entries: Vec<(String, String)> = Vec::new();
    let mut seen_norm = BTreeSet::new();
    for record in entries {
        let norm = normalize_issue_key(&record.issue);
        if !seen_norm.insert(norm.clone()) {
            continue;
        }
        if let Some((_, hold)) = state
            .ejection_holds
            .iter()
            .find(|(k, _)| normalize_issue_key(k) == norm)
        {
            held_entries.push((record.issue.clone(), hold.reason.clone()));
        }
    }
    held_entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (issue, reason) in held_entries {
        refusals.push(GateRefusal::new(
            "ejection_hold",
            format!("boarded issue {issue} has an active ejection hold ({reason})"),
        ));
    }
}

fn check_required_reviews(
    state: &ConcertState,
    train_slug: &TrainSlug,
    live_head_sha: Option<&Oid>,
    required_reviewers: &[String],
    refusals: &mut Vec<GateRefusal>,
) {
    let reviews = state
        .train_reviews
        .get(train_slug.as_str())
        .map_or(&[][..], Vec::as_slice);

    for reviewer in required_reviewers {
        let latest = reviews.iter().rev().find(|r| r.reviewer == *reviewer);
        let Some(record) = latest else {
            refusals.push(GateRefusal::new(
                "review_missing",
                format!(
                    "required reviewer '{reviewer}' has no review attestation on train '{}'",
                    train_slug.as_str()
                ),
            ));
            continue;
        };

        if let Some(head) = live_head_sha
            && record.sha != *head
        {
            refusals.push(GateRefusal::new(
                "review_stale",
                format!(
                    "required reviewer '{reviewer}' review ({}) is stale: reviewed {}, train HEAD is {}",
                    record.verdict,
                    record.sha.as_str(),
                    head.as_str()
                ),
            ));
        }

        if record.verdict != ReviewVerdict::Ready {
            refusals.push(GateRefusal::new(
                "review_not_ready",
                format!(
                    "required reviewer '{reviewer}' verdict is {} (expected READY)",
                    record.verdict
                ),
            ));
        }
    }
}

fn check_pr_gate(
    train_slug: &TrainSlug,
    live_head_sha: Option<&Oid>,
    pr: &PrGateSnapshot,
    refusals: &mut Vec<GateRefusal>,
) {
    if let Some(head) = live_head_sha
        && pr.head_sha != *head
    {
        refusals.push(GateRefusal::new(
            "pr_head_sha_mismatch",
            format!(
                "PR head SHA {} does not match train '{}' HEAD SHA {}",
                pr.head_sha.as_str(),
                train_slug.as_str(),
                head.as_str()
            ),
        ));
    }

    match &pr.ci_status {
        PrCiStatus::Passing => {}
        PrCiStatus::Pending => refusals.push(GateRefusal::new(
            "pr_ci_pending",
            "PR CI checks are pending",
        )),
        PrCiStatus::Failed(detail) => refusals.push(GateRefusal::new(
            "pr_ci_failed",
            format!("PR CI checks failed ({detail})"),
        )),
        PrCiStatus::Missing => refusals.push(GateRefusal::new(
            "pr_ci_missing",
            "PR CI check status is missing or unavailable",
        )),
    }

    if pr.unresolved_threads > 0 {
        refusals.push(GateRefusal::new(
            "pr_unresolved_threads",
            format!(
                "PR has {} unresolved review thread(s)",
                pr.unresolved_threads
            ),
        ));
    }

    if pr.changes_requested
        || pr
            .review_decision
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("CHANGES_REQUESTED"))
    {
        refusals.push(GateRefusal::new(
            "pr_changes_requested",
            "PR has an active CHANGES_REQUESTED review",
        ));
    }

    if pr.admin_bypass {
        refusals.push(GateRefusal::new(
            "pr_admin_bypass",
            "PR gate reports an admin bypass (disallowed)",
        ));
    }
}

fn build_report(
    state: &ConcertState,
    train_slug: &TrainSlug,
    train_branch: Option<String>,
    head_sha: Option<Oid>,
    required_reviewers: Vec<String>,
    pr_checked: bool,
    refusals: Vec<GateRefusal>,
) -> TrainGateReport {
    TrainGateReport {
        concert_id: state.concert_id.as_str().to_owned(),
        train: train_slug.as_str().to_owned(),
        train_branch,
        head_sha,
        ok: refusals.is_empty(),
        required_reviewers,
        pr_checked,
        refusals,
    }
}
