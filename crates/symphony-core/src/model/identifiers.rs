//! Validated domain identifiers, canonical normalization, and Git-ref-safe slug encoding.

use std::fmt;

use crate::error::UsageError;

/// Maximum length of a [`ConcertId`].
const MAX_CONCERT_ID_LEN: usize = 64;

/// Maximum length of a [`TrainSlug`].
const MAX_TRAIN_SLUG_LEN: usize = 32;

/// Validated concert identifier matching `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConcertId(String);

impl ConcertId {
    /// Validates and constructs a [`ConcertId`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidConcertId`] if `raw` does not match the allowed grammar.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        if is_valid_id_token(raw, MAX_CONCERT_ID_LEN) {
            Ok(Self(raw.to_owned()))
        } else {
            Err(UsageError::InvalidConcertId {
                value: raw.to_owned(),
            })
        }
    }

    /// Returns the raw concert identifier string slice.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Returns `refs/symphony/concerts/<concert_id>/state`.
    pub fn state_ref(&self) -> String {
        format!("refs/symphony/concerts/{}/state", self.0)
    }

    /// Returns `refs/symphony/concerts/<concert_id>/dag`.
    pub fn dag_ref(&self) -> String {
        format!("refs/symphony/concerts/{}/dag", self.0)
    }

    /// Returns `refs/symphony/concerts/<concert_id>/discoveries`.
    pub fn discoveries_ref(&self) -> String {
        format!("refs/symphony/concerts/{}/discoveries", self.0)
    }
}

impl fmt::Display for ConcertId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Validated train slug matching `[A-Za-z0-9][A-Za-z0-9._-]{0,31}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrainSlug(String);

impl TrainSlug {
    /// Validates and constructs a [`TrainSlug`].
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidTrainSlug`] if `raw` does not match the allowed grammar.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        if is_valid_id_token(raw, MAX_TRAIN_SLUG_LEN) {
            Ok(Self(raw.to_owned()))
        } else {
            Err(UsageError::InvalidTrainSlug {
                value: raw.to_owned(),
            })
        }
    }

    /// Normalizes a raw train argument (either `<slug>` or `train/<concert_id>/<slug>`).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidTrainSlug`] if the stripped slug is invalid.
    pub fn normalize(concert_id: &ConcertId, raw: &str) -> Result<Self, UsageError> {
        let prefix = format!("train/{}/", concert_id.as_str());
        let stripped = raw.strip_prefix(&prefix).unwrap_or(raw);
        Self::parse(stripped)
    }

    /// Returns the train slug string slice.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Returns the branch name `train/<concert_id>/<slug>`.
    pub fn branch_name(&self, concert_id: &ConcertId) -> String {
        format!("train/{}/{}", concert_id.as_str(), self.0)
    }

    /// Returns the managed worktree path `<worktrees_dir>/<concert_id>/train-<slug>`.
    pub fn worktree_path(&self, worktrees_dir: &str, concert_id: &ConcertId) -> String {
        let trimmed = worktrees_dir.trim_end_matches('/');
        format!("{trimmed}/{}/train-{}", concert_id.as_str(), self.0)
    }

    /// Computes the next sequential train slug (`a`..`y` -> next letter, `z` -> `t27`,
    /// `t<N>` -> `t<N+1>`, otherwise `<slug>-next`), matching Bash `next_train_slug`.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidTrainSlug`] if the derived slug exceeds 32 characters.
    pub fn next_slug(&self) -> Result<Self, UsageError> {
        let s = self.0.as_str();
        if s.len() == 1
            && let Some(b) = s.as_bytes().first().copied()
        {
            if (b'a'..=b'y').contains(&b) {
                let next_char = char::from(b.saturating_add(1));
                return Self::parse(&next_char.to_string());
            }
            if b == b'z' {
                return Self::parse("t27");
            }
        }
        if let Some(rest) = s.strip_prefix('t')
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = rest.parse::<u64>()
        {
            let next_num = num.saturating_add(1);
            return Self::parse(&format!("t{next_num}"));
        }
        Self::parse(&format!("{s}-next"))
    }
}

impl fmt::Display for TrainSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Validated GitHub-style `owner/repo` slug preserving display casing while supporting
/// ASCII case-insensitive comparison.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepoSlug {
    owner: String,
    name: String,
    full: String,
    normalized: String,
}

impl RepoSlug {
    /// Validates and parses an `owner/repo` string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidRepoSlug`] when the string is not two valid slash-separated
    /// repository segments.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        let Some((owner, name)) = raw.split_once('/') else {
            return Err(UsageError::InvalidRepoSlug {
                value: raw.to_owned(),
            });
        };
        if name.contains('/') || !is_valid_repo_segment(owner) || !is_valid_repo_segment(name) {
            return Err(UsageError::InvalidRepoSlug {
                value: raw.to_owned(),
            });
        }
        let full = format!("{owner}/{name}");
        let normalized = full.to_ascii_lowercase();
        Ok(Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
            full,
            normalized,
        })
    }

    /// Returns the original-casing owner segment.
    pub fn owner(&self) -> &str {
        self.owner.as_str()
    }

    /// Returns the original-casing repository name segment.
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// Returns the original-casing `owner/repo` string.
    pub fn as_str(&self) -> &str {
        self.full.as_str()
    }

    /// Returns the ASCII-lowercased `owner/repo` string.
    pub fn normalized(&self) -> &str {
        self.normalized.as_str()
    }

    /// Compares two repository slugs case-insensitively on ASCII.
    pub fn eq_ignore_case(&self, other: &Self) -> bool {
        self.normalized == other.normalized
    }
}

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Collision-free, Git-ref-safe encoded segment (`ascii_downcase`, `_` -> `_5f`, `.` -> `_2e`).
///
/// Guarantees that encoded components never start with `.`, contain `..`, or end with `.lock`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RefSlug(String);

impl RefSlug {
    /// Encodes a repository owner or name segment into a collision-free Git-ref-safe slug.
    pub fn encode(segment: &str) -> Self {
        let lower = segment.to_ascii_lowercase();
        let mut out = String::with_capacity(lower.len());
        for ch in lower.chars() {
            match ch {
                '_' => out.push_str("_5f"),
                '.' => out.push_str("_2e"),
                other => out.push(other),
            }
        }
        Self(out)
    }

    /// Validates an already-encoded [`RefSlug`] string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidRefSlug`] if the string is empty, contains unescaped `.` or
    /// invalid `_` escape sequences, or contains characters outside `[a-z0-9_-]`.
    pub fn parse_encoded(raw: &str) -> Result<Self, UsageError> {
        if raw.is_empty() {
            return Err(UsageError::InvalidRefSlug {
                value: raw.to_owned(),
            });
        }
        let slug = Self(raw.to_owned());
        let _ = slug.decode()?;
        Ok(slug)
    }

    /// Decodes this [`RefSlug`] back into the lowercased original repository segment.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidRefSlug`] if the encoded representation contains malformed
    /// escape sequences or disallowed characters.
    pub fn decode(&self) -> Result<String, UsageError> {
        let bytes = self.0.as_bytes();
        let mut out = String::with_capacity(bytes.len());
        let mut idx = 0usize;
        while let Some(&b) = bytes.get(idx) {
            if b == b'_' {
                let Some(hex) = bytes.get(idx.saturating_add(1)..idx.saturating_add(3)) else {
                    return Err(UsageError::InvalidRefSlug {
                        value: self.0.clone(),
                    });
                };
                match hex {
                    b"5f" => out.push('_'),
                    b"2e" => out.push('.'),
                    _ => {
                        return Err(UsageError::InvalidRefSlug {
                            value: self.0.clone(),
                        });
                    }
                }
                idx = idx.saturating_add(3);
            } else if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' {
                out.push(char::from(b));
                idx = idx.saturating_add(1);
            } else {
                return Err(UsageError::InvalidRefSlug {
                    value: self.0.clone(),
                });
            }
        }
        Ok(out)
    }

    /// Returns the encoded ref slug string slice.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for RefSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical qualified issue identifier (`owner/repo#N`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IssueId {
    repo: RepoSlug,
    number: u64,
    display: String,
    normalized: String,
}

impl IssueId {
    /// Parses a qualified issue identifier `owner/repo#<number>`.
    ///
    /// Leading zeros in the numeric suffix are normalized (e.g. `x/y#007` normalizes to `x/y#7`
    /// in its canonical key and preserves `owner/repo#7` in display).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidIssueId`] if the input is not a qualified `owner/repo#N`.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        let Some((repo_str, num_str)) = raw.split_once('#') else {
            return Err(UsageError::InvalidIssueId {
                value: raw.to_owned(),
            });
        };
        if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(UsageError::InvalidIssueId {
                value: raw.to_owned(),
            });
        }
        let repo = RepoSlug::parse(repo_str).map_err(|_| UsageError::InvalidIssueId {
            value: raw.to_owned(),
        })?;
        let number = num_str
            .parse::<u64>()
            .map_err(|_| UsageError::InvalidIssueId {
                value: raw.to_owned(),
            })?;
        Ok(Self::from_parts(repo, number))
    }

    /// Constructs a qualified [`IssueId`] from a validated [`RepoSlug`] and issue number.
    pub fn from_parts(repo: RepoSlug, number: u64) -> Self {
        let display = format!("{}#{number}", repo.as_str());
        let normalized = format!("{}#{number}", repo.normalized());
        Self {
            repo,
            number,
            display,
            normalized,
        }
    }

    /// Returns the repository slug portion.
    pub const fn repo(&self) -> &RepoSlug {
        &self.repo
    }

    /// Returns the numeric issue number.
    pub const fn number(&self) -> u64 {
        self.number
    }

    /// Returns the display `owner/repo#N` string.
    pub fn as_str(&self) -> &str {
        self.display.as_str()
    }

    /// Returns the ASCII-lowercased normalized key `owner/repo#N`.
    pub fn normalized(&self) -> &str {
        self.normalized.as_str()
    }

    /// Returns the qualified claim key `q/<owner_enc>/<repo_enc>/<num>`.
    pub fn claim_key(&self) -> String {
        let owner_enc = RefSlug::encode(self.repo.owner());
        let repo_enc = RefSlug::encode(self.repo.name());
        format!(
            "q/{}/{}/{}",
            owner_enc.as_str(),
            repo_enc.as_str(),
            self.number
        )
    }

    /// Returns the qualified Git claim ref `refs/symphony/claims/q/<owner_enc>/<repo_enc>/<num>`.
    pub fn claim_ref(&self) -> String {
        format!("refs/symphony/claims/{}", self.claim_key())
    }

    /// Returns the legacy numeric claim ref `refs/symphony/claims/<num>`.
    pub fn legacy_claim_ref(&self) -> String {
        format!("refs/symphony/claims/{}", self.number)
    }

    /// Returns the write-ahead pending-merge ref for this issue in `concert_id`.
    pub fn pending_merge_ref(&self, concert_id: &ConcertId) -> String {
        format!(
            "refs/symphony/concerts/{}/pending-merges/{}",
            concert_id.as_str(),
            self.claim_key()
        )
    }

    /// Returns the worker branch name `symphony/<concert_id>/<owner_enc>/<repo_enc>/issue-<num>`.
    pub fn branch_name(&self, concert_id: &ConcertId) -> String {
        let owner_enc = RefSlug::encode(self.repo.owner());
        let repo_enc = RefSlug::encode(self.repo.name());
        format!(
            "symphony/{}/{}/{}/issue-{}",
            concert_id.as_str(),
            owner_enc.as_str(),
            repo_enc.as_str(),
            self.number
        )
    }

    /// Returns the managed worker worktree path
    /// `<worktrees_dir>/<concert_id>/<owner_enc>--<repo_enc>--issue-<num>`.
    pub fn worktree_path(&self, worktrees_dir: &str, concert_id: &ConcertId) -> String {
        let trimmed = worktrees_dir.trim_end_matches('/');
        let owner_enc = RefSlug::encode(self.repo.owner());
        let repo_enc = RefSlug::encode(self.repo.name());
        format!(
            "{trimmed}/{}/{}--{}--issue-{}",
            concert_id.as_str(),
            owner_enc.as_str(),
            repo_enc.as_str(),
            self.number
        )
    }
}

impl fmt::Display for IssueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parsed `--issue` selector: either a qualified `owner/repo#N` or bare numeric `#N` / `N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueSelector {
    /// Fully qualified `owner/repo#N` issue identifier.
    Qualified(IssueId),
    /// Bare numeric issue selector (`42` or `#42`).
    Numeric {
        /// Original raw selector string.
        raw: String,
        /// Parsed numeric issue number.
        number: u64,
    },
}

impl IssueSelector {
    /// Parses a raw `--issue` selector (`42`, `#42`, or `owner/repo#42`).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidIssueId`] if the selector matches neither form.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        let digits = raw.strip_prefix('#').unwrap_or(raw);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let number = digits
                .parse::<u64>()
                .map_err(|_| UsageError::InvalidIssueId {
                    value: raw.to_owned(),
                })?;
            return Ok(Self::Numeric {
                raw: raw.to_owned(),
                number,
            });
        }
        IssueId::parse(raw).map(Self::Qualified)
    }

    /// Returns the numeric issue number regardless of whether the selector was qualified.
    pub const fn number(&self) -> u64 {
        match self {
            Self::Qualified(id) => id.number(),
            Self::Numeric { number, .. } => *number,
        }
    }
}

/// Normalizes any issue key string to match Bash `norm_id` / `normalize_issue_key`:
/// `owner/repo#007` -> `owner_lower/repo_lower#7`, otherwise ASCII-lowercased string.
pub fn normalize_issue_key(raw: &str) -> String {
    if let Some((repo_part, num_part)) = raw.split_once('#') {
        let lower_repo = repo_part.to_ascii_lowercase();
        if let Ok(num) = num_part.parse::<u64>() {
            return format!("{lower_repo}#{num}");
        }
        return format!("{lower_repo}#{num_part}");
    }
    raw.to_ascii_lowercase()
}

/// Extracts the lowercased `owner/repo` prefix of an issue string, or `""` if unqualified.
pub fn repo_of_issue(raw: &str) -> String {
    match raw.split_once('#') {
        Some((repo_part, _)) => repo_part.to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Extracts the trailing numeric issue number from an issue string if present.
pub fn issue_number_of(raw: &str) -> Option<u64> {
    let tail = raw.rsplit('#').next()?;
    tail.parse::<u64>().ok()
}

/// Git repository hash object format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjectFormat {
    /// 160-bit SHA-1 (40 lowercase hexadecimal characters).
    Sha1,
    /// 256-bit SHA-256 (64 lowercase hexadecimal characters).
    Sha256,
}

impl ObjectFormat {
    /// Expected hexadecimal length for object IDs in this format.
    pub const fn hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }

    /// Parses `git rev-parse --show-object-format` output (`sha1` or `sha256`).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidPayload`] for unknown object formats.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        match raw.trim() {
            "sha1" => Ok(Self::Sha1),
            "sha256" => Ok(Self::Sha256),
            other => Err(UsageError::InvalidPayload {
                detail: format!("unsupported git object format '{other}'"),
            }),
        }
    }
}

/// Validated SHA-1 (40-hex) or SHA-256 (64-hex) Git object identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid {
    hex: String,
    format: ObjectFormat,
}

impl Oid {
    /// Parses a full SHA-1 or SHA-256 hexadecimal Git object ID (normalizing uppercase hex to
    /// lowercase).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidOid`] if length is neither 40 nor 64 or contains non-hex
    /// characters.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        let format = match raw.len() {
            40 => ObjectFormat::Sha1,
            64 => ObjectFormat::Sha256,
            _ => {
                return Err(UsageError::InvalidOid {
                    value: raw.to_owned(),
                });
            }
        };
        if !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UsageError::InvalidOid {
                value: raw.to_owned(),
            });
        }
        Ok(Self {
            hex: raw.to_ascii_lowercase(),
            format,
        })
    }

    /// Returns the all-zero null OID for `format`.
    pub fn zero(format: ObjectFormat) -> Self {
        Self {
            hex: "0".repeat(format.hex_len()),
            format,
        }
    }

    /// Returns the object format (SHA-1 or SHA-256).
    pub const fn format(&self) -> ObjectFormat {
        self.format
    }

    /// Returns `true` if every character in this OID is `'0'`.
    pub fn is_zero(&self) -> bool {
        self.hex.bytes().all(|b| b == b'0')
    }

    /// Returns the lowercase hexadecimal OID string slice.
    pub fn as_str(&self) -> &str {
        self.hex.as_str()
    }

    /// Returns the 10-character abbreviated OID prefix used in diagnostics.
    pub fn short(&self) -> String {
        self.hex.chars().take(10).collect()
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Discovery ticket classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscoveryKind {
    /// Implementation or verification failure.
    Failed,
    /// Missing dependency edge discovered during execution.
    MissingEdge,
    /// New follow-up task identified during execution.
    NewTask,
    /// Blocked on an external condition or dependency.
    Blocked,
}

impl DiscoveryKind {
    /// Parses a wire discovery kind string.
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidDiscoveryKind`] for unknown kinds.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        match raw {
            "failed" => Ok(Self::Failed),
            "missing-edge" => Ok(Self::MissingEdge),
            "new-task" => Ok(Self::NewTask),
            "blocked" => Ok(Self::Blocked),
            other => Err(UsageError::InvalidDiscoveryKind {
                value: other.to_owned(),
            }),
        }
    }

    /// Returns the canonical wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::MissingEdge => "missing-edge",
            Self::NewTask => "new-task",
            Self::Blocked => "blocked",
        }
    }
}

impl fmt::Display for DiscoveryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Discovery ticket lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscoveryStatus {
    /// Unresolved open discovery ticket.
    Open,
    /// Resolved discovery ticket.
    Resolved,
}

impl DiscoveryStatus {
    /// Parses a wire discovery status string (`open` or `resolved`).
    ///
    /// # Errors
    ///
    /// Returns [`UsageError::InvalidPayload`] for unknown status values.
    pub fn parse(raw: &str) -> Result<Self, UsageError> {
        match raw {
            "open" => Ok(Self::Open),
            "resolved" => Ok(Self::Resolved),
            other => Err(UsageError::InvalidPayload {
                detail: format!("invalid discovery status '{other}'"),
            }),
        }
    }

    /// Returns the canonical wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
        }
    }
}

impl fmt::Display for DiscoveryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parses a `--sem-capacity <name>=<positive-int>` CLI argument.
///
/// # Errors
///
/// Returns [`UsageError::InvalidSemaphoreCapacity`] if the syntax or capacity is invalid.
pub fn parse_semaphore_capacity(raw: &str) -> Result<(String, u64), UsageError> {
    let Some((name, val_str)) = raw.split_once('=') else {
        return Err(UsageError::InvalidSemaphoreCapacity {
            value: raw.to_owned(),
        });
    };
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
    {
        return Err(UsageError::InvalidSemaphoreCapacity {
            value: raw.to_owned(),
        });
    }
    if val_str.is_empty()
        || val_str.len() > 9
        || val_str.starts_with('0')
        || !val_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(UsageError::InvalidSemaphoreCapacity {
            value: raw.to_owned(),
        });
    }
    let cap = val_str
        .parse::<u64>()
        .map_err(|_| UsageError::InvalidSemaphoreCapacity {
            value: raw.to_owned(),
        })?;
    if cap == 0 {
        return Err(UsageError::InvalidSemaphoreCapacity {
            value: raw.to_owned(),
        });
    }
    Ok((name.to_owned(), cap))
}

/// Parses a `--max-in-flight-trains <positive-int>` CLI argument.
///
/// # Errors
///
/// Returns [`UsageError::InvalidMaxInFlightTrains`] if `raw` is not a positive base-10 integer
/// (`>= 1`, without leading zeros or signs).
pub fn parse_max_in_flight_trains(raw: &str) -> Result<u64, UsageError> {
    if raw.is_empty()
        || raw.len() > 9
        || raw.starts_with('0')
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(UsageError::InvalidMaxInFlightTrains {
            value: raw.to_owned(),
        });
    }
    let val = raw
        .parse::<u64>()
        .map_err(|_| UsageError::InvalidMaxInFlightTrains {
            value: raw.to_owned(),
        })?;
    if val == 0 {
        return Err(UsageError::InvalidMaxInFlightTrains {
            value: raw.to_owned(),
        });
    }
    Ok(val)
}

fn is_valid_id_token(raw: &str, max_len: usize) -> bool {
    if raw.is_empty() || raw.len() > max_len {
        return false;
    }
    let mut bytes = raw.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_valid_repo_segment(raw: &str) -> bool {
    let mut bytes = raw.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
