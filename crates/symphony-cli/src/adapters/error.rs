//! Boundary-typed error definitions for CLI adapters.
//!
//! Distinguishes operational/domain failures (`EXIT_DOMAIN = 1`) from usage,
//! configuration, and missing-dependency failures (`EXIT_USAGE_OR_ENV = 2`).

use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;

/// Exit code for operational, CAS, or domain failures.
pub const EXIT_DOMAIN: u8 = 1;

/// Exit code for usage, environment, or missing external binary failures.
pub const EXIT_USAGE_OR_ENV: u8 = 2;

/// Error caused by invalid invocation arguments, environment setup, or missing binaries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UsageOrEnvError {
    /// A required external executable was not found on `PATH`.
    MissingBinary {
        /// Executable name searched on `PATH`.
        binary: String,
        /// Actionable remediation hint.
        hint: String,
    },
    /// Operation was invoked outside a Git repository.
    NotAGitRepository {
        /// Working directory inspected.
        cwd: PathBuf,
    },
    /// Invalid environment variable, configuration value, or argument.
    InvalidInput {
        /// Parameter or environment variable name.
        name: String,
        /// Reason the value was rejected.
        reason: String,
    },
    /// External store reported a usage or unreadable-store error (exit 2).
    StoreError {
        /// Program that exited with status 2.
        program: String,
        /// Captured stderr output.
        stderr: String,
    },
}

impl UsageOrEnvError {
    /// Returns the CLI exit code for usage and environment errors (`2`).
    pub const fn exit_code(&self) -> u8 {
        EXIT_USAGE_OR_ENV
    }
}

impl fmt::Display for UsageOrEnvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBinary { binary, hint } => {
                if hint.is_empty() {
                    write!(f, "missing required dependency: {binary}")
                } else {
                    write!(f, "missing required dependency: {binary} ({hint})")
                }
            }
            Self::NotAGitRepository { cwd } => {
                write!(f, "must be run inside a git repository: {}", cwd.display())
            }
            Self::InvalidInput { name, reason } => {
                write!(f, "invalid {name}: {reason}")
            }
            Self::StoreError { program, stderr } => {
                write!(f, "{program} store error: {}", stderr.trim())
            }
        }
    }
}

impl Error for UsageOrEnvError {}

/// Errors produced by [`crate::adapters::GitAdapter`].
#[derive(Debug)]
#[non_exhaustive]
pub enum GitError {
    /// Worktree is not attached to the requested local ref at its expected tip.
    UnexpectedCheckout {
        /// Worktree selected for mutation.
        worktree: PathBuf,
        /// Fully qualified local branch ref.
        reference: String,
        /// Expected tip in the concert repository.
        tip: String,
    },
    /// Usage, environment, or missing `git` binary error (exit 2).
    UsageOrEnv(UsageOrEnvError),
    /// Atomic local compare-and-swap update failed because the ref moved or already existed.
    CasConflict {
        /// Target Git refname.
        reference: String,
        /// Expected OID passed to `git update-ref`.
        expected_oid: String,
        /// Diagnostic stderr from `git update-ref`.
        detail: String,
    },
    /// Atomic remote `--force-with-lease` push was rejected due to concurrent update.
    RemoteCasConflict {
        /// Git remote name.
        remote: String,
        /// Primary refname involved in the rejected push.
        reference: String,
        /// Diagnostic stderr from `git push`.
        detail: String,
    },
    /// Required Git ref does not exist.
    RefNotFound {
        /// Missing Git refname.
        reference: String,
    },
    /// Merge conflicted and was cleanly aborted with `git merge --abort`.
    MergeConflict {
        /// Source branch being merged.
        branch: String,
        /// Target worktree path where the merge was attempted.
        worktree: PathBuf,
        /// Diagnostic stderr/stdout from `git merge`.
        detail: String,
    },
    /// Revert conflicted and was cleanly aborted with `git revert --abort`.
    RevertConflict {
        /// Merge commit being reverted.
        commit: String,
        /// Target worktree path where the revert was attempted.
        worktree: PathBuf,
        /// Diagnostic stderr/stdout from `git revert`.
        detail: String,
    },
    /// A `git` subprocess exited with an unexpected non-zero status.
    CommandFailed {
        /// Subcommand arguments passed to `git`.
        args: Vec<String>,
        /// Process exit code if terminated normally.
        status: Option<i32>,
        /// Captured stderr output.
        stderr: String,
    },
    /// Output returned by `git` violated expected format or UTF-8 constraints.
    InvalidOutput {
        /// Operation context.
        context: String,
        /// Details about the malformed output.
        detail: String,
    },
    /// Operating-system I/O error interacting with `git` or local paths.
    Io {
        /// Operation context.
        context: String,
        /// Underlying I/O error.
        source: io::Error,
    },
}

impl GitError {
    /// Returns the CLI exit code corresponding to this error.
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::UsageOrEnv(err) => err.exit_code(),
            Self::UnexpectedCheckout { .. }
            | Self::CasConflict { .. }
            | Self::RemoteCasConflict { .. }
            | Self::RefNotFound { .. }
            | Self::MergeConflict { .. }
            | Self::RevertConflict { .. }
            | Self::CommandFailed { .. }
            | Self::InvalidOutput { .. }
            | Self::Io { .. } => EXIT_DOMAIN,
        }
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UsageOrEnv(err) => write!(f, "{err}"),
            Self::UnexpectedCheckout {
                worktree,
                reference,
                tip,
            } => write!(
                f,
                "expected worktree {} to be attached to {reference} at {tip} in this repository",
                worktree.display()
            ),
            Self::CasConflict {
                reference,
                expected_oid,
                detail,
            } => write!(
                f,
                "atomic CAS update failed for {reference} (expected {expected_oid}): {}",
                detail.trim()
            ),
            Self::RemoteCasConflict {
                remote,
                reference,
                detail,
            } => write!(
                f,
                "remote cas push failed on {remote} for {reference}: {}",
                detail.trim()
            ),
            Self::RefNotFound { reference } => write!(f, "git ref not found: {reference}"),
            Self::MergeConflict {
                branch,
                worktree,
                detail,
            } => write!(
                f,
                "merge conflict merging {branch} into {} (aborted cleanly): {}",
                worktree.display(),
                detail.trim()
            ),
            Self::RevertConflict {
                commit,
                worktree,
                detail,
            } => write!(
                f,
                "revert conflict reverting {commit} in {} (aborted cleanly): {}",
                worktree.display(),
                detail.trim()
            ),
            Self::CommandFailed {
                args,
                status,
                stderr,
            } => write!(
                f,
                "git {} failed (status {:?}): {}",
                args.join(" "),
                status,
                stderr.trim()
            ),
            Self::InvalidOutput { context, detail } => {
                write!(f, "invalid git output during {context}: {detail}")
            }
            Self::Io { context, source } => write!(f, "git i/o error during {context}: {source}"),
        }
    }
}

impl Error for GitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::UsageOrEnv(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::UnexpectedCheckout { .. }
            | Self::CasConflict { .. }
            | Self::RemoteCasConflict { .. }
            | Self::RefNotFound { .. }
            | Self::MergeConflict { .. }
            | Self::RevertConflict { .. }
            | Self::CommandFailed { .. }
            | Self::InvalidOutput { .. } => None,
        }
    }
}

impl From<UsageOrEnvError> for GitError {
    fn from(value: UsageOrEnvError) -> Self {
        Self::UsageOrEnv(value)
    }
}

/// Errors produced by [`crate::adapters::LockAdapter`].
#[derive(Debug)]
#[non_exhaustive]
pub enum LockError {
    /// Usage, configuration, store error, or missing `git-locks` binary (exit 2).
    UsageOrEnv(UsageOrEnvError),
    /// Lock acquisition was refused because one or more keys are currently held.
    Refused {
        /// Lock keys requested.
        keys: Vec<String>,
        /// Process exit code if available.
        status: Option<i32>,
        /// Diagnostic stderr from `git-locks`.
        stderr: String,
    },
    /// `git-locks` exited with an unexpected status (for example 125 on lost ownership).
    CommandFailed {
        /// Process exit code if available.
        status: Option<i32>,
        /// Captured stderr output.
        stderr: String,
    },
    /// Output returned by `git-locks` could not be parsed.
    InvalidOutput {
        /// Operation context.
        context: String,
        /// Details about the malformed output.
        detail: String,
    },
    /// Operating-system I/O error spawning or communicating with `git-locks`.
    Io {
        /// Operation context.
        context: String,
        /// Underlying I/O error.
        source: io::Error,
    },
}

impl LockError {
    /// Returns the CLI exit code corresponding to this error.
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::UsageOrEnv(err) => err.exit_code(),
            Self::Refused { .. }
            | Self::CommandFailed { .. }
            | Self::InvalidOutput { .. }
            | Self::Io { .. } => EXIT_DOMAIN,
        }
    }
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UsageOrEnv(err) => write!(f, "{err}"),
            Self::Refused {
                keys,
                status,
                stderr,
            } => write!(
                f,
                "lock refused for [{}] (status {:?}): {}",
                keys.join(", "),
                status,
                stderr.trim()
            ),
            Self::CommandFailed { status, stderr } => {
                write!(
                    f,
                    "git-locks failed (status {:?}): {}",
                    status,
                    stderr.trim()
                )
            }
            Self::InvalidOutput { context, detail } => {
                write!(f, "invalid git-locks output during {context}: {detail}")
            }
            Self::Io { context, source } => {
                write!(f, "git-locks i/o error during {context}: {source}")
            }
        }
    }
}

impl Error for LockError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::UsageOrEnv(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::Refused { .. } | Self::CommandFailed { .. } | Self::InvalidOutput { .. } => None,
        }
    }
}

impl From<UsageOrEnvError> for LockError {
    fn from(value: UsageOrEnvError) -> Self {
        Self::UsageOrEnv(value)
    }
}

/// Errors produced by [`crate::adapters::ClockAdapter`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClockError {
    /// Invalid `SYMPHONY_NOW` override value (exit 2).
    UsageOrEnv(UsageOrEnvError),
}

impl ClockError {
    /// Returns the CLI exit code corresponding to this error (`2`).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::UsageOrEnv(err) => err.exit_code(),
        }
    }
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UsageOrEnv(err) => write!(f, "{err}"),
        }
    }
}

impl Error for ClockError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::UsageOrEnv(err) => Some(err),
        }
    }
}

impl From<UsageOrEnvError> for ClockError {
    fn from(value: UsageOrEnvError) -> Self {
        Self::UsageOrEnv(value)
    }
}

/// Errors produced by [`crate::adapters::TaskaliskAdapter`].
#[derive(Debug)]
#[non_exhaustive]
pub enum TaskaliskError {
    /// Usage, environment, or missing `taskalisk` binary error (exit 2).
    UsageOrEnv(UsageOrEnvError),
    /// `taskalisk plan` exited with a non-zero status.
    PlanFailed {
        /// Process exit code if available.
        status: Option<i32>,
        /// Captured stderr output.
        stderr: String,
    },
    /// The `taskalisk.plan` record was missing or had `ok != true`.
    PlanNotOk {
        /// Summary status (`missing` or `not_ok`).
        status: String,
    },
    /// Expected artifact path was missing or unreadable.
    MissingArtifact {
        /// Artifact kind requested (for example `graph`).
        kind: String,
    },
    /// Output NDJSON or artifact file was malformed.
    InvalidOutput {
        /// Operation context.
        context: String,
        /// Failure detail.
        detail: String,
    },
    /// Operating-system I/O error invoking `taskalisk` or reading artifacts.
    Io {
        /// Operation context.
        context: String,
        /// Underlying I/O error.
        source: io::Error,
    },
}

impl TaskaliskError {
    /// Returns the CLI exit code corresponding to this error.
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::UsageOrEnv(err) => err.exit_code(),
            Self::PlanFailed { .. }
            | Self::PlanNotOk { .. }
            | Self::MissingArtifact { .. }
            | Self::InvalidOutput { .. }
            | Self::Io { .. } => EXIT_DOMAIN,
        }
    }
}

impl fmt::Display for TaskaliskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UsageOrEnv(err) => write!(f, "{err}"),
            Self::PlanFailed { status, stderr } => write!(
                f,
                "taskalisk plan failed (status {:?}): {}",
                status,
                stderr.trim()
            ),
            Self::PlanNotOk { status } => {
                write!(f, "taskalisk plan was not ok (status: {status})")
            }
            Self::MissingArtifact { kind } => {
                write!(
                    f,
                    "taskalisk plan did not produce a readable {kind} artifact"
                )
            }
            Self::InvalidOutput { context, detail } => {
                write!(f, "invalid taskalisk output during {context}: {detail}")
            }
            Self::Io { context, source } => {
                write!(f, "taskalisk i/o error during {context}: {source}")
            }
        }
    }
}

impl Error for TaskaliskError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::UsageOrEnv(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::PlanFailed { .. }
            | Self::PlanNotOk { .. }
            | Self::MissingArtifact { .. }
            | Self::InvalidOutput { .. } => None,
        }
    }
}

impl From<UsageOrEnvError> for TaskaliskError {
    fn from(value: UsageOrEnvError) -> Self {
        Self::UsageOrEnv(value)
    }
}
