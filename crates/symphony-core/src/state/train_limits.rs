//! Pure train size limit parsing, `git diff --numstat -z` decoding, cumulative diff
//! aggregation, and hard boarding cap enforcement.

#![deny(clippy::arithmetic_side_effects)]

use std::borrow::Cow;
use std::collections::BTreeSet;

use crate::error::{DomainError, TrainLimitKind, UsageError};
use crate::model::{ConcertState, IssueId, TrainLimits};

/// One parsed file entry from `git diff --numstat -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumstatEntry {
    /// Raw Git file path bytes (new path for renames/copies), preserved losslessly so distinct
    /// non-UTF-8 Unix paths do not collide under lossy display conversion.
    pub path: Vec<u8>,
    /// Lines added (`0` for binary files reported as `-`).
    pub added: u64,
    /// Lines deleted (`0` for binary files reported as `-`).
    pub deleted: u64,
    /// `true` when Git reported `-` for line counts (binary file).
    pub is_binary: bool,
}

impl NumstatEntry {
    /// Renders `path` lossily as UTF-8 for display/logging only.
    #[must_use]
    pub fn display_path(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.path)
    }
}

/// Aggregated cumulative diff size across train + candidate branch numstat outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrainDiffSummary {
    /// Count of unique changed files (binary files included).
    pub changed_files: u64,
    /// Total changed lines (`added + deleted`, saturating on overflow; binary files add `0`).
    pub changed_lines: u64,
}

/// Parses a strictly positive decimal integer CLI/env train limit value (`1..=999_999_999`).
///
/// Rejects empty strings, zero, leading zeros, signs/negatives, and non-ASCII digits.
///
/// # Errors
///
/// Returns [`UsageError::InvalidTrainLimit`] when `raw` is not a valid positive integer.
pub fn parse_positive_train_limit(flag: &str, raw: &str) -> Result<u64, UsageError> {
    let valid_shape = !raw.is_empty()
        && raw.len() <= 9
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit());
    if !valid_shape {
        return Err(UsageError::InvalidTrainLimit {
            flag: flag.to_owned(),
            value: raw.to_owned(),
        });
    }
    raw.parse::<u64>()
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| UsageError::InvalidTrainLimit {
            flag: flag.to_owned(),
            value: raw.to_owned(),
        })
}

/// Parses NUL-delimited `git diff --numstat -z` bytes into typed [`NumstatEntry`] records.
///
/// Supports text entries (`<added>\t<deleted>\t<path>\0`), binary entries (`-\t-\t<path>\0`),
/// and rename/copy entries (`<added>\t<deleted>\t\0<old_path>\0<new_path>\0`).
///
/// # Errors
///
/// Returns [`UsageError::InvalidPayload`] if any record is malformed or truncated.
pub fn parse_numstat_z(raw: &[u8]) -> Result<Vec<NumstatEntry>, UsageError> {
    let mut entries = Vec::new();
    let mut tokens = raw.split(|&b| b == 0);

    while let Some(token) = tokens.next() {
        if token.is_empty() {
            continue;
        }
        let (added_bytes, rest_after_first) =
            split_once_byte(token, b'\t').ok_or_else(|| UsageError::InvalidPayload {
                detail: "malformed git diff --numstat -z entry: missing first tab".to_owned(),
            })?;
        let (deleted_bytes, path_bytes) =
            split_once_byte(rest_after_first, b'\t').ok_or_else(|| UsageError::InvalidPayload {
                detail: "malformed git diff --numstat -z entry: missing second tab".to_owned(),
            })?;

        let (added, deleted, is_binary) = parse_numstat_counts(added_bytes, deleted_bytes)?;

        let path = if path_bytes.is_empty() {
            // Rename/copy format: `<added>\t<deleted>\t\0<old_path>\0<new_path>\0`.
            let old_path = tokens.next().filter(|s| !s.is_empty()).ok_or_else(|| {
                UsageError::InvalidPayload {
                    detail: "truncated git diff --numstat -z rename record: missing old path"
                        .to_owned(),
                }
            })?;
            let _ = old_path;
            let new_path = tokens.next().filter(|s| !s.is_empty()).ok_or_else(|| {
                UsageError::InvalidPayload {
                    detail: "truncated git diff --numstat -z rename record: missing new path"
                        .to_owned(),
                }
            })?;
            new_path.to_vec()
        } else {
            path_bytes.to_vec()
        };

        entries.push(NumstatEntry {
            path,
            added,
            deleted,
            is_binary,
        });
    }

    Ok(entries)
}

fn split_once_byte(slice: &[u8], delim: u8) -> Option<(&[u8], &[u8])> {
    let pos = slice.iter().position(|&b| b == delim)?;
    let head = slice.get(..pos)?;
    let tail_start = pos.checked_add(1)?;
    let tail = slice.get(tail_start..)?;
    Some((head, tail))
}

fn parse_numstat_counts(added: &[u8], deleted: &[u8]) -> Result<(u64, u64, bool), UsageError> {
    if added == b"-" && deleted == b"-" {
        return Ok((0, 0, true));
    }
    let add_val = parse_numstat_u64(added, "added")?;
    let del_val = parse_numstat_u64(deleted, "deleted")?;
    Ok((add_val, del_val, false))
}

fn parse_numstat_u64(raw: &[u8], label: &str) -> Result<u64, UsageError> {
    let text = std::str::from_utf8(raw).map_err(|_| UsageError::InvalidPayload {
        detail: format!("non-UTF-8 numstat {label} count"),
    })?;
    text.parse::<u64>().map_err(|_| UsageError::InvalidPayload {
        detail: format!("invalid numstat {label} count '{text}'"),
    })
}

/// Computes the cumulative changed file count (deduplicated by path) and changed line count
/// (saturating sum of additions + deletions) across the active train's existing diff and the
/// candidate branch's diff.
pub fn summarize_cumulative_diff(
    train_entries: &[NumstatEntry],
    candidate_entries: &[NumstatEntry],
) -> TrainDiffSummary {
    let mut unique_files: BTreeSet<&[u8]> = BTreeSet::new();
    let mut changed_lines: u64 = 0;

    for entry in train_entries.iter().chain(candidate_entries.iter()) {
        unique_files.insert(entry.path.as_slice());
        changed_lines = changed_lines
            .saturating_add(entry.added)
            .saturating_add(entry.deleted);
    }

    let changed_files = u64::try_from(unique_files.len()).unwrap_or(u64::MAX);
    TrainDiffSummary {
        changed_files,
        changed_lines,
    }
}

/// Enforces hard train boarding limits (`max_issues`, optional `max_files`, optional `max_lines`)
/// before mutating the active train.
///
/// Exact boundaries (`current_issues + 1 == max_issues`, `changed_files == max_files`,
/// `changed_lines == max_lines`) are permitted; exceeding any cap returns
/// [`DomainError::TrainLimitExceeded`].
///
/// # Errors
///
/// Returns [`DomainError::TrainLimitExceeded`] if boarding `canonical_issue` would exceed any
/// configured limit.
pub fn validate_train_limits(
    state: &ConcertState,
    effective_limits: TrainLimits,
    cumulative_diff: Option<TrainDiffSummary>,
    canonical_issue: &IssueId,
) -> Result<(), DomainError> {
    let train_slug = state.active_train.slug.as_str();
    let current_issues =
        u64::try_from(state.train_issues.get(train_slug).map_or(0, Vec::len)).unwrap_or(u64::MAX);

    let train_is_empty = current_issues == 0;

    if current_issues >= effective_limits.max_issues {
        return Err(DomainError::TrainLimitExceeded {
            concert_id: state.concert_id.as_str().to_owned(),
            train_slug: train_slug.to_owned(),
            train_branch: state.active_train.branch.clone(),
            issue: canonical_issue.as_str().to_owned(),
            kind: TrainLimitKind::Issues,
            measured: current_issues,
            limit: effective_limits.max_issues,
            train_is_empty,
        });
    }

    if let Some(diff) = cumulative_diff {
        if let Some(max_files) = effective_limits.max_files
            && diff.changed_files > max_files
        {
            return Err(DomainError::TrainLimitExceeded {
                concert_id: state.concert_id.as_str().to_owned(),
                train_slug: train_slug.to_owned(),
                train_branch: state.active_train.branch.clone(),
                issue: canonical_issue.as_str().to_owned(),
                kind: TrainLimitKind::Files,
                measured: diff.changed_files,
                limit: max_files,
                train_is_empty,
            });
        }
        if let Some(max_lines) = effective_limits.max_lines
            && diff.changed_lines > max_lines
        {
            return Err(DomainError::TrainLimitExceeded {
                concert_id: state.concert_id.as_str().to_owned(),
                train_slug: train_slug.to_owned(),
                train_branch: state.active_train.branch.clone(),
                issue: canonical_issue.as_str().to_owned(),
                kind: TrainLimitKind::Lines,
                measured: diff.changed_lines,
                limit: max_lines,
                train_is_empty,
            });
        }
    }

    Ok(())
}

/// Returns `true` when post-merge counts have reached any configured train departure cap.
pub fn train_caps_reached(
    effective_limits: TrainLimits,
    boarded_issues: usize,
    cumulative_diff: Option<TrainDiffSummary>,
) -> bool {
    let issues_u64 = u64::try_from(boarded_issues).unwrap_or(u64::MAX);
    if issues_u64 >= effective_limits.max_issues {
        return true;
    }
    if let Some(diff) = cumulative_diff {
        if effective_limits
            .max_files
            .is_some_and(|cap| diff.changed_files >= cap)
        {
            return true;
        }
        if effective_limits
            .max_lines
            .is_some_and(|cap| diff.changed_lines >= cap)
        {
            return true;
        }
    }
    false
}
