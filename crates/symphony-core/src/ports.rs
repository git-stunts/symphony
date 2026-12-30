//! HEXAGON port traits isolating `symphony-core` from Git, `git-locks`, clock, and Taskalisk I/O.

use std::collections::BTreeMap;

use crate::error::PortError;
use crate::model::{ObjectFormat, Oid};

/// Describes a registered Git worktree entry from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    /// Absolute filesystem path to the worktree directory.
    pub path: String,
    /// Checked-out branch ref (`refs/heads/...`), if attached.
    pub branch_ref: Option<String>,
}

/// Request to execute an operation under a set of `git-locks` path locks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockRequest {
    /// Human-readable audit note recorded with the lock.
    pub note: String,
    /// Logical lock keys (e.g. `.git/`, `symphony/claims/`, `symphony/concerts/<id>/state`).
    pub keys: Vec<String>,
    /// Lock holder identity.
    pub holder: String,
    /// Lock lease TTL in seconds.
    pub ttl_seconds: u64,
    /// Maximum wait duration in seconds before failing acquisition.
    pub wait_seconds: u64,
}

/// Request to invoke `taskalisk plan` through [`TaskaliskPort`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskaliskPlanRequest {
    /// Optional roadmap root issue selector (`--root`).
    pub roadmap: Option<String>,
    /// Operator semaphore capacity overrides (`--sem-capacity`).
    pub sem_capacities: BTreeMap<String, u64>,
}

/// Raw artifacts returned by a live `taskalisk plan` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskaliskPlanOutput {
    /// Raw Parley/Taskalisk NDJSON plan stream.
    pub plan_ndjson: String,
    /// Raw contents of the generated `dag.json` graph artifact.
    pub dag_json: String,
    /// Optional Parley receipt path reported by `parley.run.bootstrap`.
    pub receipt_path: Option<String>,
}

/// Port for Git ref-container CAS storage, worktrees, branches, merges, reverts, and remotes.
pub trait GitPort {
    /// Detects the repository's Git object hash format (`sha1` or `sha256`).
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] if Git cannot be executed or reports an unrecognized format.
    fn object_format(&self) -> Result<ObjectFormat, PortError>;

    /// Resolves the current OID of `ref_name`, returning `None` when the ref does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on unexpected Git execution failure.
    fn ref_oid(&self, ref_name: &str) -> Result<Option<Oid>, PortError>;

    /// Reads the `payload.json` blob stored in the commit pointed to by `ref_name`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError::NotFound`] if the ref does not exist, or another [`PortError`] on I/O
    /// failure.
    fn ref_read_json(&self, ref_name: &str) -> Result<String, PortError>;

    /// Atomically writes `json_payload` as a commit-backed `payload.json` at `ref_name`,
    /// requiring the previous OID to match `expected_old_oid` (or `None` to require creation).
    ///
    /// # Errors
    ///
    /// Returns [`PortError::CasConflict`] if the ref moved concurrently.
    fn ref_write_json_cas(
        &self,
        ref_name: &str,
        json_payload: &str,
        expected_old_oid: Option<&Oid>,
        commit_msg: &str,
    ) -> Result<Oid, PortError>;

    /// Atomically creates a new commit-backed `payload.json` ref, returning `Ok(None)` when the
    /// ref already exists.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on unexpected Git failure.
    fn ref_try_create_json_cas(
        &self,
        ref_name: &str,
        json_payload: &str,
        commit_msg: &str,
    ) -> Result<Option<Oid>, PortError>;

    /// Atomically deletes `ref_name` if its current OID equals `expected_old_oid`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError::CasConflict`] if the ref moved concurrently.
    fn ref_delete_cas(&self, ref_name: &str, expected_old_oid: &Oid) -> Result<(), PortError>;

    /// Lists all ref names matching any of the given ref prefixes (e.g. `refs/symphony/claims/`).
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn list_refs(&self, prefixes: &[&str]) -> Result<Vec<String>, PortError>;

    /// Checks whether a local branch `refs/heads/<branch>` exists.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn branch_exists(&self, branch: &str) -> Result<bool, PortError>;

    /// Resolves a Git revision expression (inside `worktree_dir` when `Some`) to a full commit
    /// [`Oid`].
    ///
    /// # Errors
    ///
    /// Returns [`PortError::NotFound`] if the revision cannot be resolved.
    fn rev_parse_commit(&self, worktree_dir: Option<&str>, rev: &str) -> Result<Oid, PortError>;

    /// Checks whether `ancestor` is an ancestor of `descendant` in `worktree_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn is_ancestor(
        &self,
        worktree_dir: Option<&str>,
        ancestor: &Oid,
        descendant: &Oid,
    ) -> Result<bool, PortError>;

    /// Returns `true` if `worktree_dir` has no uncommitted working-tree or index changes.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn is_worktree_clean(&self, worktree_dir: &str) -> Result<bool, PortError>;

    /// Lists all registered worktrees from `git worktree list --porcelain`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, PortError>;

    /// Creates a new worktree at `path`, optionally creating a new branch from `start_point`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn worktree_add(
        &self,
        path: &str,
        branch: &str,
        create_from: Option<&str>,
    ) -> Result<(), PortError>;

    /// Removes a registered worktree at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn worktree_remove(&self, path: &str, force: bool) -> Result<(), PortError>;

    /// Prunes stale worktree administrative metadata.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn worktree_prune(&self) -> Result<(), PortError>;

    /// Performs `git merge --no-ff --no-edit -m <msg> <branch>` inside `train_worktree`,
    /// cleanly aborting on conflict and returning the resulting merge commit [`Oid`].
    ///
    /// # Errors
    ///
    /// Returns [`PortError::MergeConflict`] if the merge conflicts (after clean abort).
    fn merge_no_ff(
        &self,
        train_worktree: &str,
        branch: &str,
        message: &str,
    ) -> Result<Oid, PortError>;

    /// Performs `git revert --no-edit -m 1 <merge_sha>` inside `train_worktree`, cleanly
    /// aborting on conflict and returning the resulting revert commit [`Oid`].
    ///
    /// # Errors
    ///
    /// Returns [`PortError::RevertConflict`] if the revert conflicts (after clean abort).
    fn revert_merge_commit(&self, train_worktree: &str, merge_sha: &Oid) -> Result<Oid, PortError>;

    /// Queries the current OID of `ref_name` on `remote` via `git ls-remote`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn remote_ref_oid(&self, remote: &str, ref_name: &str) -> Result<Option<Oid>, PortError>;

    /// Fetches remote refs matching `refspec` from `remote`.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on Git command failure.
    fn remote_fetch(&self, remote: &str, refspec: &str, prune: bool) -> Result<(), PortError>;

    /// Performs an atomic `--force-with-lease` push of `(refspec, expected_remote_oid)` tuples.
    ///
    /// Returns `Ok(true)` if the push succeeded, or `Ok(false)` on a lease/CAS conflict.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] on unexpected Git failure.
    fn remote_push_atomic_cas(
        &self,
        remote: &str,
        updates: &[(String, String, Option<Oid>)],
    ) -> Result<bool, PortError>;
}

/// Port for acquiring distributed/local advisory path locks via `git-locks`.
pub trait LockPort {
    /// Runs `action` while holding all locks specified in `request`.
    ///
    /// Implementations must fail closed with [`PortError::MissingDependency`] when `git-locks`
    /// is unavailable.
    ///
    /// # Errors
    ///
    /// Returns [`PortError`] if lock acquisition fails or `action` returns an error.
    fn with_locks<T, E>(
        &self,
        request: &LockRequest,
        action: impl FnOnce() -> Result<T, E>,
    ) -> Result<Result<T, E>, PortError>;
}

/// Port for wall timestamps honoring `SYMPHONY_NOW` in adapters.
pub trait ClockPort {
    /// Returns UTC for live and Unix-epoch clocks. An explicit ISO override
    /// passes through verbatim, including its offset and fractional seconds.
    /// Callers must not assume a trailing `Z` for overrides.
    fn now_iso_utc(&self) -> String;

    /// Returns the Git commit date string (`<epoch> +0000` or ISO-8601).
    fn commit_date(&self) -> String;
}

/// Port for invoking Taskalisk planning and reading its emitted graph/receipt artifacts.
pub trait TaskaliskPort {
    /// Executes `taskalisk plan` and returns the captured NDJSON stream, `dag.json` text, and
    /// optional receipt path.
    ///
    /// # Errors
    ///
    /// Returns [`PortError::MissingDependency`] if `taskalisk` is missing, or another
    /// [`PortError`] if planning fails.
    fn plan(&self, request: &TaskaliskPlanRequest) -> Result<TaskaliskPlanOutput, PortError>;
}
