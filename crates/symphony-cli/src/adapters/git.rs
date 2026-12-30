//! Git CLI adapter supporting SHA-1 and SHA-256 repositories, commit-backed
//! JSON CAS refs, worktrees, merges, reverts, and remote `--force-with-lease` CAS.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::clock::ClockAdapter;
use super::error::{GitError, UsageOrEnvError};

const AUTHOR_NAME: &str = "git-symphony";
const AUTHOR_EMAIL: &str = "symphony@git-stunts.local";
const ADMISSION_REF: &str = "refs/symphony/admission";
const CLAIMS_PREFIX: &str = "refs/symphony/claims/";

/// Git repository object hash format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObjectFormat {
    /// 40-hex-character SHA-1 object IDs.
    Sha1,
    /// 64-hex-character SHA-256 object IDs.
    Sha256,
}

impl ObjectFormat {
    /// Returns the all-zero OID representing an absent ref for this repository format.
    #[must_use]
    pub const fn zero_oid(self) -> &'static str {
        match self {
            Self::Sha1 => "0000000000000000000000000000000000000000",
            Self::Sha256 => "0000000000000000000000000000000000000000000000000000000000000000",
        }
    }

    /// Returns the hex length of valid OIDs for this object format.
    #[must_use]
    pub const fn oid_hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }

    /// Returns the Git object-format flag name (`"sha1"` or `"sha256"`).
    #[must_use]
    pub const fn as_git_name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }

    /// Returns `true` if `oid` is the all-zero OID for this repository format.
    #[must_use]
    pub fn is_zero_oid(self, oid: &str) -> bool {
        oid == self.zero_oid()
    }
}

/// Refname and OID returned by ref enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefEntry {
    /// Full Git refname (for example `refs/symphony/claims/q/org/repo/1`).
    pub reference: String,
    /// Commit or object OID pointed to by the ref.
    pub oid: String,
}

/// Commit-backed JSON ref entry returned by ref enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRefEntry {
    /// Full Git refname.
    pub reference: String,
    /// Commit OID pointed to by the ref.
    pub oid: String,
    /// Raw contents of `<ref>:payload.json`.
    pub payload_json: String,
}

/// Checkout state of a registered Git worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorktreeCheckout {
    /// Bare repository entry.
    Bare,
    /// Detached `HEAD` entry.
    Detached,
    /// Attached to a branch ref.
    Branch {
        /// Short branch name when `full_ref` starts with `refs/heads/`.
        name: String,
        /// Full branch refname (for example `refs/heads/main`).
        full_ref: String,
    },
}

/// Metadata parsed from `git worktree list --porcelain -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInfo {
    /// Filesystem path of the worktree.
    pub path: PathBuf,
    /// Current `HEAD` commit OID if present.
    pub head: Option<String>,
    /// Checkout state (bare, detached, or attached branch).
    pub checkout: WorktreeCheckout,
    /// Whether the worktree is locked.
    pub locked: bool,
    /// Whether the worktree is prunable.
    pub prunable: bool,
}

impl WorktreeInfo {
    /// Returns the full branch refname if attached to a branch.
    #[must_use]
    pub fn branch_ref(&self) -> Option<&str> {
        match &self.checkout {
            WorktreeCheckout::Branch { full_ref, .. } => Some(full_ref.as_str()),
            WorktreeCheckout::Bare | WorktreeCheckout::Detached => None,
        }
    }

    /// Returns the short branch name if attached to a branch.
    #[must_use]
    pub fn branch(&self) -> Option<&str> {
        match &self.checkout {
            WorktreeCheckout::Branch { name, .. } => Some(name.as_str()),
            WorktreeCheckout::Bare | WorktreeCheckout::Detached => None,
        }
    }
}

/// Specification for adding a Git worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorktreeAddSpec {
    /// Attach a worktree to an existing local branch.
    ExistingBranch {
        /// Existing local branch name.
        branch: String,
    },
    /// Create a new local branch at `start_point` and check it out in the worktree.
    NewBranch {
        /// New local branch name.
        branch: String,
        /// Starting commit or branch ref.
        start_point: String,
    },
}

/// Removal policy for `git worktree remove`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeRemoveMode {
    /// Refuse to remove a dirty worktree.
    Safe,
    /// Force removal even if uncommitted changes exist.
    Force,
}

/// One atomic compare-and-swap update in a remote `git push --atomic --force-with-lease`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCasUpdate {
    /// Local source ref or OID to push, or `None` to delete `remote_ref`.
    pub source: Option<String>,
    /// Target refname on the remote.
    pub remote_ref: String,
    /// Expected current OID on the remote, or `None` if expected absent.
    pub expected_remote_oid: Option<String>,
}

/// Resolved absolute `GIT_*` path overrides passed to child `git` and `git-locks`
/// processes when entering the stable repository root, preserving relative inherited
/// `GIT_DIR` / `GIT_WORK_TREE` / `GIT_INDEX_FILE` paths and explicit bare repository
/// selection under `safe.bareRepository=explicit`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitEnvOverrides {
    /// Resolved absolute `GIT_DIR` override.
    pub git_dir: Option<OsString>,
    /// Resolved absolute `GIT_WORK_TREE` override.
    pub git_work_tree: Option<OsString>,
    /// Resolved absolute `GIT_INDEX_FILE` override.
    pub git_index_file: Option<OsString>,
}

impl GitEnvOverrides {
    /// Resolves any inherited relative `GIT_DIR`, `GIT_WORK_TREE`, or `GIT_INDEX_FILE`
    /// environment variables against `original_cwd`.
    #[must_use]
    pub fn resolve_inherited(original_cwd: &Path) -> Self {
        Self {
            git_dir: resolve_inherited_git_path("GIT_DIR", original_cwd),
            git_work_tree: resolve_inherited_git_path("GIT_WORK_TREE", original_cwd),
            git_index_file: resolve_inherited_git_path("GIT_INDEX_FILE", original_cwd),
        }
    }

    /// Applies any configured overrides to a child process `Command`.
    pub fn apply(&self, cmd: &mut Command) {
        if let Some(val) = &self.git_dir {
            cmd.env("GIT_DIR", val);
        }
        if let Some(val) = &self.git_work_tree {
            cmd.env("GIT_WORK_TREE", val);
        }
        if let Some(val) = &self.git_index_file {
            cmd.env("GIT_INDEX_FILE", val);
        }
    }

    /// Applies only the resolved `GIT_DIR` override and removes `GIT_WORK_TREE` /
    /// `GIT_INDEX_FILE`, for `git worktree add`/`remove` commands whose internal status
    /// and checkout helpers must inspect the target worktree rather than the main index.
    pub fn apply_git_dir_only(&self, cmd: &mut Command) {
        if let Some(val) = &self.git_dir {
            cmd.env("GIT_DIR", val);
        }
        cmd.env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE");
    }

    /// Clears `GIT_DIR`, `GIT_WORK_TREE`, and `GIT_INDEX_FILE` on `cmd` so commands
    /// targeting a separate linked worktree discover that worktree's own `.git`.
    pub fn clear_for_other_worktree(cmd: &mut Command) {
        cmd.env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
    }
}

fn resolve_inherited_git_path(var: &str, original_cwd: &Path) -> Option<OsString> {
    let val = std::env::var_os(var)?;
    if val.is_empty() {
        return None;
    }
    let path = Path::new(&val);
    if path.is_relative() {
        Some(canonicalize_best_effort(&original_cwd.join(path)).into_os_string())
    } else {
        Some(val)
    }
}

/// Git CLI process adapter.
#[derive(Debug, Clone)]
pub struct GitAdapter {
    original_objects: bool,
    repo_dir: PathBuf,
    git_bin: OsString,
    path_env: Option<OsString>,
    git_env: GitEnvOverrides,
    object_format: ObjectFormat,
    clock: ClockAdapter,
}

impl GitAdapter {
    /// Discovers repository object format and verifies `git` availability in `cwd`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::UsageOrEnv`] when `git` is missing or `cwd` is not a Git repository.
    pub fn discover(cwd: impl Into<PathBuf>, clock: ClockAdapter) -> Result<Self, GitError> {
        Self::with_env(cwd, "git", None, clock)
    }

    /// Creates a `GitAdapter` with an explicit binary name and optional `PATH` override.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::UsageOrEnv`] when `git_bin` is missing or `cwd` is not a Git repository.
    pub fn with_env(
        cwd: impl Into<PathBuf>,
        git_bin: impl Into<OsString>,
        path_env: Option<OsString>,
        clock: ClockAdapter,
    ) -> Result<Self, GitError> {
        let repo_dir = cwd.into();
        let git_bin = git_bin.into();

        let probe = Self {
            original_objects: false,
            repo_dir: repo_dir.clone(),
            git_bin,
            path_env,
            git_env: GitEnvOverrides::default(),
            object_format: ObjectFormat::Sha1,
            clock,
        };

        let common_out = probe.run_raw(&repo_dir, &["rev-parse", "--git-common-dir"], None, &[])?;
        if !common_out.status.success() {
            return Err(GitError::UsageOrEnv(UsageOrEnvError::NotAGitRepository {
                cwd: repo_dir,
            }));
        }

        let object_format = probe.detect_object_format()?;
        Ok(Self {
            object_format,
            ..probe
        })
    }

    /// Returns the working directory bound to this adapter.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }

    /// Returns the resolved `GIT_*` environment overrides bound to this adapter.
    #[must_use]
    pub const fn git_env(&self) -> &GitEnvOverrides {
        &self.git_env
    }

    /// Returns the detected repository object format (`Sha1` or `Sha256`).
    #[must_use]
    pub const fn object_format(&self) -> ObjectFormat {
        self.object_format
    }

    /// Returns the all-zero OID matching this repository's object format.
    #[must_use]
    pub const fn zero_oid(&self) -> &'static str {
        self.object_format.zero_oid()
    }

    /// Resolves the canonical main repository root directory.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git rev-parse --git-common-dir` fails.
    pub fn repo_main_root(&self) -> Result<PathBuf, GitError> {
        let raw = self.run_stdout_trimmed(&self.repo_dir, &["rev-parse", "--git-common-dir"])?;
        let common_path = if Path::new(&raw).is_absolute() {
            PathBuf::from(&raw)
        } else {
            self.repo_dir.join(&raw)
        };
        let canonical = canonicalize_best_effort(&common_path);
        if canonical.file_name() == Some(OsStr::new(".git"))
            && let Some(parent) = canonical.parent()
        {
            return Ok(parent.to_path_buf());
        }
        Ok(canonical)
    }

    /// Rebinds this adapter to the stable main repository root (the main worktree root,
    /// or `--git-common-dir` for a bare repository) so subsequent Git commands never run
    /// from a linked worktree that gets deleted mid-command.
    ///
    /// Resolves any inherited relative `GIT_DIR` / `GIT_WORK_TREE` / `GIT_INDEX_FILE`
    /// environment variables against the original working directory and explicitly pins
    /// `GIT_DIR` to the bare repository path when the stable root is bare (preserving
    /// `safe.bareRepository=explicit`).
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if resolving the main repository root fails.
    pub fn into_stable_root(mut self) -> Result<Self, GitError> {
        let mut overrides = GitEnvOverrides::resolve_inherited(&self.repo_dir);
        let raw_common =
            self.run_stdout_trimmed(&self.repo_dir, &["rev-parse", "--git-common-dir"])?;
        let common_path = if Path::new(&raw_common).is_absolute() {
            PathBuf::from(&raw_common)
        } else {
            self.repo_dir.join(&raw_common)
        };
        let common_dir = canonicalize_best_effort(&common_path);
        let is_bare = self.is_bare_git_dir(&common_dir)?;

        if is_bare {
            self.repo_dir.clone_from(&common_dir);
            if overrides.git_dir.is_none() {
                overrides.git_dir = Some(common_dir.into_os_string());
            }
        } else if common_dir.file_name() == Some(OsStr::new(".git"))
            && let Some(parent) = common_dir.parent()
        {
            self.repo_dir = parent.to_path_buf();
        } else {
            self.repo_dir = common_dir;
        }
        self.git_env = overrides;
        Ok(self)
    }

    fn is_bare_git_dir(&self, git_dir: &Path) -> Result<bool, GitError> {
        let mut cmd = Command::new(&self.git_bin);
        cmd.arg("--git-dir")
            .arg(git_dir)
            .args(["rev-parse", "--is-bare-repository"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path_env) = &self.path_env {
            cmd.env("PATH", path_env);
        }
        let out = cmd.output().map_err(|err| map_spawn_error(err, "git"))?;
        if !out.status.success() {
            return Ok(false);
        }
        let text = decode_utf8_trimmed(&out.stdout, "is-bare-repository")?;
        Ok(text == "true")
    }

    /// Resolves the default base branch (`main` if present, otherwise current symbolic `HEAD`).
    ///
    /// # Errors
    ///
    /// Returns [`GitError::UsageOrEnv`] if neither `main` nor a symbolic `HEAD` branch exists.
    pub fn default_base_branch(&self) -> Result<String, GitError> {
        if self.branch_exists("main")? {
            return Ok(String::from("main"));
        }
        let out = self.run_raw(
            &self.repo_dir,
            &["symbolic-ref", "--short", "HEAD"],
            None,
            &[],
        )?;
        if out.status.success() {
            let branch = decode_utf8_trimmed(&out.stdout, "symbolic-ref HEAD")?;
            if !branch.is_empty() {
                return Ok(branch);
            }
        }
        Err(GitError::UsageOrEnv(UsageOrEnvError::InvalidInput {
            name: String::from("base branch"),
            reason: String::from("cannot determine base branch; pass --base <branch>"),
        }))
    }

    /// Returns whether `reference` exists locally.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if spawning `git` fails.
    pub fn ref_exists(&self, reference: &str) -> Result<bool, GitError> {
        let out = self.run_raw(
            &self.repo_dir,
            &["show-ref", "--verify", "--quiet", reference],
            None,
            &[],
        )?;
        Ok(out.status.success())
    }

    /// Returns whether local branch `refs/heads/<branch>` exists.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if spawning `git` fails.
    pub fn branch_exists(&self, branch: &str) -> Result<bool, GitError> {
        self.ref_exists(&format!("refs/heads/{branch}"))
    }

    /// Force-deletes a local branch (`git branch -D <branch>`).
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git branch -D` fails.
    pub fn delete_branch_force(&self, branch: &str) -> Result<(), GitError> {
        self.run_checked(&self.repo_dir, &["branch", "-D", branch])?;
        Ok(())
    }

    /// Returns the OID of `reference`, or `Ok(None)` if the ref does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] on Git failure or a successful lookup without a usable OID.
    pub fn ref_oid(&self, reference: &str) -> Result<Option<String>, GitError> {
        let args = ["rev-parse", "--verify", "--quiet", reference];
        let out = self.run_raw(&self.repo_dir, &args, None, &[])?;
        match out.status.code() {
            Some(0) => {}
            Some(1) => return Ok(None),
            status => {
                return Err(GitError::CommandFailed {
                    args: args.into_iter().map(String::from).collect(),
                    status,
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                });
            }
        }
        let oid = decode_utf8_trimmed(&out.stdout, "ref_oid")?;
        if oid.is_empty() {
            Err(GitError::InvalidOutput {
                context: format!("ref_oid({reference})"),
                detail: String::from("empty object ID"),
            })
        } else {
            Ok(Some(oid))
        }
    }

    /// Reads `<reference>:payload.json`, returning `Ok(None)` if the ref does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if the ref exists without `payload.json` or `git` fails.
    pub fn ref_read_json(&self, reference: &str) -> Result<Option<String>, GitError> {
        if !self.ref_exists(reference)? {
            return Ok(None);
        }
        self.read_json_payload(reference).map(Some)
    }

    /// Read a required payload directly at the specified revision.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] for a missing or unreadable payload.
    pub(crate) fn read_json_payload(&self, reference: &str) -> Result<String, GitError> {
        let spec = format!("{reference}:payload.json");
        let out = self.run_checked(&self.repo_dir, &["show", &spec])?;
        let text = String::from_utf8(out.stdout).map_err(|err| GitError::InvalidOutput {
            context: format!("ref_read_json({reference})"),
            detail: err.to_string(),
        })?;
        Ok(text)
    }

    /// Reads `<reference>:payload.json` or fails with [`GitError::RefNotFound`].
    ///
    /// # Errors
    ///
    /// Returns [`GitError::RefNotFound`] if the ref does not exist.
    pub fn ref_read_json_required(&self, reference: &str) -> Result<String, GitError> {
        self.ref_read_json(reference)?
            .ok_or_else(|| GitError::RefNotFound {
                reference: reference.to_owned(),
            })
    }

    /// Creates a commit containing `payload.json` and updates `reference` via atomic CAS.
    ///
    /// Passing `expected_old_oid = None` expects the ref to be absent (all-zero OID).
    ///
    /// # Errors
    ///
    /// Returns [`GitError::CasConflict`] if `reference` does not match `expected_old_oid`.
    pub fn ref_write_json_cas(
        &self,
        reference: &str,
        json_payload: &str,
        expected_old_oid: Option<&str>,
        commit_msg: &str,
    ) -> Result<String, GitError> {
        let old_oid = expected_old_oid.unwrap_or_else(|| self.zero_oid());
        let commit_oid = self.build_json_commit(json_payload, expected_old_oid, commit_msg)?;
        self.update_ref_cas(reference, &commit_oid, old_oid)?;
        Ok(commit_oid)
    }

    /// Creates a commit containing `payload.json` and updates `reference` in a single atomic
    /// `git update-ref --stdin -z` transaction that also verifies every `(verify_ref, expected_oid)`
    /// precondition.
    ///
    /// If `reference` or any verified ref moved concurrently, no ref is modified and
    /// [`GitError::CasConflict`] is returned.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::CasConflict`] if `reference` or any entry in `verify_refs` does not
    /// match its expected OID.
    pub fn ref_write_json_cas_with_verify(
        &self,
        reference: &str,
        json_payload: &str,
        expected_old_oid: Option<&str>,
        commit_msg: &str,
        verify_refs: &[(&str, &str)],
    ) -> Result<String, GitError> {
        if verify_refs.is_empty() {
            return self.ref_write_json_cas(reference, json_payload, expected_old_oid, commit_msg);
        }
        let old_oid = expected_old_oid.unwrap_or_else(|| self.zero_oid());
        let commit_oid = self.build_json_commit(json_payload, expected_old_oid, commit_msg)?;
        self.update_ref_cas_with_verify(reference, &commit_oid, old_oid, verify_refs)?;
        Ok(commit_oid)
    }

    /// Atomically creates a new commit-backed JSON ref expecting the ref to be absent.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::CasConflict`] if the ref already exists or a concurrent writer won.
    pub fn ref_try_create_json_cas(
        &self,
        reference: &str,
        json_payload: &str,
        commit_msg: &str,
    ) -> Result<String, GitError> {
        self.ref_write_json_cas(reference, json_payload, None, commit_msg)
    }

    /// Atomically updates `reference` to point at `new_oid` expecting `expected_old_oid`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::CasConflict`] if `reference` moved concurrently.
    pub fn ref_update_oid_cas(
        &self,
        reference: &str,
        new_oid: &str,
        expected_old_oid: Option<&str>,
    ) -> Result<(), GitError> {
        let old_oid = expected_old_oid.unwrap_or_else(|| self.zero_oid());
        self.update_ref_cas(reference, new_oid, old_oid)
    }

    /// Atomically deletes `reference` expecting it to currently point at `expected_old_oid`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::CasConflict`] if the ref moved or is already absent.
    pub fn ref_delete_cas(&self, reference: &str, expected_old_oid: &str) -> Result<(), GitError> {
        let out = self.run_raw(
            &self.repo_dir,
            &["update-ref", "-d", reference, expected_old_oid],
            None,
            &[],
        )?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if is_cas_stderr(&stderr) {
            return Err(GitError::CasConflict {
                reference: reference.to_owned(),
                expected_oid: expected_old_oid.to_owned(),
                detail: stderr,
            });
        }
        Err(GitError::CommandFailed {
            args: vec![
                String::from("update-ref"),
                String::from("-d"),
                reference.to_owned(),
                expected_old_oid.to_owned(),
            ],
            status: out.status.code(),
            stderr,
        })
    }

    /// Enumerates refs matching `prefixes` in deterministic sorted refname order.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git for-each-ref` fails.
    pub fn list_refs(&self, prefixes: &[&str]) -> Result<Vec<RefEntry>, GitError> {
        let mut args = vec![
            String::from("for-each-ref"),
            String::from("--format=%(refname)\t%(objectname)"),
        ];
        for prefix in prefixes {
            args.push((*prefix).to_owned());
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.run_checked(&self.repo_dir, &arg_refs)?;
        let text = String::from_utf8(out.stdout).map_err(|err| GitError::InvalidOutput {
            context: String::from("list_refs"),
            detail: err.to_string(),
        })?;
        let mut entries = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let Some((reference, oid)) = line.split_once('\t') else {
                return Err(GitError::InvalidOutput {
                    context: String::from("list_refs"),
                    detail: format!("missing tab separator in line: {line}"),
                });
            };
            entries.push(RefEntry {
                reference: reference.to_owned(),
                oid: oid.to_owned(),
            });
        }
        Ok(entries)
    }

    /// Enumerates commit-backed JSON refs matching `prefixes` and reads each `payload.json`.
    ///
    /// Refs without a readable `payload.json` blob are skipped, matching `refs.sh`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if ref enumeration fails.
    pub fn list_ref_json_entries(&self, prefixes: &[&str]) -> Result<Vec<JsonRefEntry>, GitError> {
        let refs = self.list_refs(prefixes)?;
        let mut results = Vec::with_capacity(refs.len());
        for entry in refs {
            let spec = format!("{}:payload.json", entry.reference);
            let out = self.run_raw(&self.repo_dir, &["show", &spec], None, &[])?;
            if !out.status.success() {
                continue;
            }
            let payload_json =
                String::from_utf8(out.stdout).map_err(|err| GitError::InvalidOutput {
                    context: format!("list_ref_json_entries({})", entry.reference),
                    detail: err.to_string(),
                })?;
            results.push(JsonRefEntry {
                reference: entry.reference,
                oid: entry.oid,
                payload_json,
            });
        }
        Ok(results)
    }

    /// Resolves `rev^{commit}` to a full commit OID.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `rev` cannot be resolved to a commit.
    pub fn resolve_commit(&self, rev: &str, in_dir: Option<&Path>) -> Result<String, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let spec = format!("{rev}^{{commit}}");
        self.run_stdout_trimmed(dir, &["rev-parse", "--verify", &spec])
    }

    /// Checks the checkout targeted by a locked worktree operation.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] on Git failure, a foreign repository, a detached or
    /// unexpected branch, or a tip change since the caller resolved the ref.
    pub(crate) fn verify_checkout(
        &self,
        worktree: &Path,
        reference: &str,
        tip: &str,
    ) -> Result<(), GitError> {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        // A symbolic alias can resolve to the right tip while HEAD names a
        // different branch. Check the direct target and final destination.
        let args = ["symbolic-ref", "--quiet", "--no-recurse", "HEAD"];
        let direct = self.run_raw(worktree, &args, None, &[])?;
        // Only status 1 means detached HEAD. Preserve fatal Git diagnostics.
        if !direct.status.success() && direct.status.code() != Some(1) {
            return Err(GitError::CommandFailed {
                args: args.into_iter().map(String::from).collect(),
                status: direct.status.code(),
                stderr: String::from_utf8_lossy(&direct.stderr).into_owned(),
            });
        }
        if !direct.status.success()
            || direct.stdout.strip_suffix(b"\n") != Some(reference.as_bytes())
            || self
                .run_checked(worktree, &["symbolic-ref", "HEAD"])?
                .stdout
                != direct.stdout
            || self.run_checked(worktree, &common)?.stdout
                != self.run_checked(&self.repo_dir, &common)?.stdout
            || self.resolve_commit("HEAD", Some(worktree))? != tip
        {
            return Err(GitError::UnexpectedCheckout {
                worktree: worktree.to_owned(),
                reference: reference.to_owned(),
                tip: tip.to_owned(),
            });
        }
        Ok(())
    }

    /// Returns the ordered parent commit OIDs of `commit`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git rev-list --parents` fails.
    pub fn commit_parents(
        &self,
        commit: &str,
        in_dir: Option<&Path>,
    ) -> Result<Vec<String>, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let line = self.run_stdout_trimmed(dir, &["rev-list", "--parents", "-n", "1", commit])?;
        Ok(line.split_whitespace().skip(1).map(str::to_owned).collect())
    }

    /// Pin event payloads, subjects and receipts to their actual object IDs.
    pub(crate) fn use_original_objects(&mut self) {
        self.original_objects = true;
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.git_bin);
        if self.original_objects {
            cmd.arg("--no-replace-objects");
        }
        cmd
    }

    /// Check the original commit headers, even when rev-list hides or grafts parents.
    ///
    /// # Errors
    ///
    /// Returns a Git error if the commit cannot be read.
    pub(crate) fn parents_match(&self, commit: &str, parents: &[String]) -> Result<bool, GitError> {
        let raw = self.run_checked(&self.repo_dir, &["cat-file", "commit", commit])?;
        Ok(raw
            .stdout
            .split(|b| *b == b'\n')
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.strip_prefix(b"parent "))
            .eq(parents.iter().map(String::as_bytes)))
    }

    /// Returns the subject line (`%s`) of `commit`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git show` fails.
    pub fn commit_subject(&self, commit: &str, in_dir: Option<&Path>) -> Result<String, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        self.run_stdout_trimmed(dir, &["show", "-s", "--format=%s", commit])
    }

    /// Returns `true` when `ancestor` is an ancestor of `descendant`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git merge-base` exits with an error status other than 1.
    pub fn is_ancestor(
        &self,
        ancestor: &str,
        descendant: &str,
        in_dir: Option<&Path>,
    ) -> Result<bool, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let out = self.run_raw(
            dir,
            &["merge-base", "--is-ancestor", ancestor, descendant],
            None,
            &[],
        )?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            code => Err(GitError::CommandFailed {
                args: vec![
                    String::from("merge-base"),
                    String::from("--is-ancestor"),
                    ancestor.to_owned(),
                    descendant.to_owned(),
                ],
                status: code,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
        }
    }

    /// Lists merge commit OIDs in `range` (`git rev-list --merges <range>`).
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git rev-list` fails.
    pub fn rev_list_merges(
        &self,
        range: &str,
        in_dir: Option<&Path>,
    ) -> Result<Vec<String>, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let out = self.run_checked(dir, &["rev-list", "--merges", range])?;
        let text = String::from_utf8(out.stdout).map_err(|err| GitError::InvalidOutput {
            context: String::from("rev_list_merges"),
            detail: err.to_string(),
        })?;
        Ok(text
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Returns raw NUL-delimited `git diff --numstat -z <base>...<head> --` bytes.
    ///
    /// Uses Git's three-dot merge-base range (`merge-base(base, head)..head`) so unrelated commits
    /// added onto `base` after branching do not skew the measured diff size.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git diff` fails (e.g. an unresolvable ref or missing merge base).
    pub fn diff_numstat_z(
        &self,
        base: &str,
        head: &str,
        in_dir: Option<&Path>,
    ) -> Result<Vec<u8>, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let range = format!("{base}...{head}");
        let out = self.run_checked(dir, &["diff", "--numstat", "-z", &range, "--"])?;
        Ok(out.stdout)
    }

    /// Returns raw NUL-delimited `git diff --numstat -z <base> <target> --` bytes comparing two
    /// commits or trees directly.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git diff` fails.
    pub fn diff_trees_numstat_z(
        &self,
        base: &str,
        target: &str,
        in_dir: Option<&Path>,
    ) -> Result<Vec<u8>, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let out = self.run_checked(dir, &["diff", "--numstat", "-z", base, target, "--"])?;
        Ok(out.stdout)
    }

    /// Resolves the best common ancestor commit OID of `rev_a` and `rev_b` (`git merge-base`).
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git merge-base` fails.
    pub fn merge_base(
        &self,
        rev_a: &str,
        rev_b: &str,
        in_dir: Option<&Path>,
    ) -> Result<String, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        self.run_stdout_trimmed(dir, &["merge-base", rev_a, rev_b])
    }

    /// Computes the prospective merged tree OID of `head` and `other` without modifying any
    /// worktree, index, or ref (`git merge-tree --write-tree <head> <other>`).
    ///
    /// Returns `Ok(Some(tree_oid))` on a clean prospective merge, or `Ok(None)` if the merge
    /// would conflict (exit 1) or if the installed Git binary predates `--write-tree` (exit 129).
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] on unexpected Git execution failures or invalid UTF-8 output.
    pub fn merge_tree_write_tree(
        &self,
        head: &str,
        other: &str,
        in_dir: Option<&Path>,
    ) -> Result<Option<String>, GitError> {
        let dir = in_dir.unwrap_or(&self.repo_dir);
        let out = self.run_raw(dir, &["merge-tree", "--write-tree", head, other], None, &[])?;
        match out.status.code() {
            Some(0) => {
                let text =
                    String::from_utf8(out.stdout).map_err(|err| GitError::InvalidOutput {
                        context: String::from("merge-tree --write-tree"),
                        detail: err.to_string(),
                    })?;
                let tree_oid = text.lines().next().unwrap_or_default().trim().to_owned();
                if tree_oid.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(tree_oid))
                }
            }
            Some(1 | 129) => Ok(None),
            code => Err(GitError::CommandFailed {
                args: vec![
                    String::from("merge-tree"),
                    String::from("--write-tree"),
                    head.to_owned(),
                    other.to_owned(),
                ],
                status: code,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
        }
    }

    /// Lists all registered Git worktrees using `git worktree list --porcelain -z`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git worktree list` fails or output is malformed.
    pub fn list_worktrees(&self) -> Result<Vec<WorktreeInfo>, GitError> {
        let out = self.run_checked(&self.repo_dir, &["worktree", "list", "--porcelain", "-z"])?;
        parse_worktree_porcelain_z(&out.stdout)
    }

    /// Finds an existing on-disk worktree currently checked out on `branch`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if listing worktrees fails.
    pub fn find_worktree_for_branch(&self, branch: &str) -> Result<Option<PathBuf>, GitError> {
        let target_ref = format!("refs/heads/{branch}");
        for wt in self.list_worktrees()? {
            if wt.branch_ref() == Some(target_ref.as_str()) && wt.path.is_dir() {
                return Ok(Some(wt.path));
            }
        }
        Ok(None)
    }

    /// Checks whether `path` matches any registered worktree, canonicalizing symlinks.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if listing worktrees fails.
    pub fn is_worktree_registered(&self, path: &Path) -> Result<bool, GitError> {
        let target = canonicalize_best_effort(path);
        for wt in self.list_worktrees()? {
            if canonicalize_best_effort(&wt.path) == target {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Adds a Git worktree at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git worktree add` fails.
    pub fn worktree_add(&self, path: &Path, spec: &WorktreeAddSpec) -> Result<(), GitError> {
        let mut args: Vec<OsString> = vec![
            OsString::from("worktree"),
            OsString::from("add"),
            OsString::from("--quiet"),
        ];
        match spec {
            WorktreeAddSpec::ExistingBranch { branch } => {
                args.push(path.as_os_str().to_owned());
                args.push(OsString::from(branch));
            }
            WorktreeAddSpec::NewBranch {
                branch,
                start_point,
            } => {
                args.push(OsString::from("-b"));
                args.push(OsString::from(branch));
                args.push(path.as_os_str().to_owned());
                args.push(OsString::from(start_point));
            }
        }
        self.run_checked_os(&self.repo_dir, &args)?;
        Ok(())
    }

    /// Removes a Git worktree at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git worktree remove` fails.
    pub fn worktree_remove(&self, path: &Path, mode: WorktreeRemoveMode) -> Result<(), GitError> {
        let mut args: Vec<OsString> = vec![OsString::from("worktree"), OsString::from("remove")];
        if mode == WorktreeRemoveMode::Force {
            args.push(OsString::from("--force"));
        }
        args.push(path.as_os_str().to_owned());
        self.run_checked_os(&self.repo_dir, &args)?;
        Ok(())
    }

    /// Prunes stale worktree administrative files.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git worktree prune` fails.
    pub fn worktree_prune(&self) -> Result<(), GitError> {
        self.run_checked(&self.repo_dir, &["worktree", "prune"])?;
        Ok(())
    }

    /// Returns `true` when `worktree_path` has no staged, unstaged, or untracked changes.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git status --porcelain` fails.
    pub fn is_worktree_clean(&self, worktree_path: &Path) -> Result<bool, GitError> {
        let out = self.run_checked(worktree_path, &["status", "--porcelain"])?;
        Ok(out.stdout.is_empty())
    }

    /// Returns the dirty `git status --porcelain` lines for `worktree_path`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git status --porcelain` fails.
    pub fn worktree_dirty_entries(&self, worktree_path: &Path) -> Result<Vec<String>, GitError> {
        let out = self.run_checked(worktree_path, &["status", "--porcelain"])?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Performs a `--no-ff` merge of `commit_or_branch` (a commit OID or branch name) into
    /// `worktree_path`, cleanly aborting on conflict.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::MergeConflict`] if the merge conflicts and is aborted.
    pub fn merge_no_ff(
        &self,
        worktree_path: &Path,
        commit_or_branch: &str,
        message: &str,
    ) -> Result<String, GitError> {
        let out = self.run_raw(
            worktree_path,
            &[
                "merge",
                "--no-ff",
                "--no-edit",
                "-m",
                message,
                commit_or_branch,
            ],
            None,
            &[],
        )?;
        if out.status.success() {
            return self.run_stdout_trimmed(worktree_path, &["rev-parse", "--verify", "HEAD"]);
        }

        let detail = combine_output(&out);
        let in_merge = self.has_git_state_ref(worktree_path, "MERGE_HEAD")?;
        if in_merge || is_conflict_text(&detail) {
            let _ = self.run_raw(worktree_path, &["merge", "--abort"], None, &[]);
            return Err(GitError::MergeConflict {
                branch: commit_or_branch.to_owned(),
                worktree: worktree_path.to_path_buf(),
                detail,
            });
        }

        Err(GitError::CommandFailed {
            args: vec![
                String::from("merge"),
                String::from("--no-ff"),
                String::from("--no-edit"),
                String::from("-m"),
                message.to_owned(),
                commit_or_branch.to_owned(),
            ],
            status: out.status.code(),
            stderr: detail,
        })
    }

    /// Reverts a merge commit with `-m 1` in `worktree_path`, cleanly aborting on conflict.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::RevertConflict`] if the revert conflicts and is aborted.
    pub fn revert_merge_commit(
        &self,
        worktree_path: &Path,
        merge_commit: &str,
    ) -> Result<String, GitError> {
        let out = self.run_raw(
            worktree_path,
            &["revert", "--no-edit", "-m", "1", merge_commit],
            None,
            &[],
        )?;
        if out.status.success() {
            return self.run_stdout_trimmed(worktree_path, &["rev-parse", "--verify", "HEAD"]);
        }

        let detail = combine_output(&out);
        let in_revert = self.has_git_state_ref(worktree_path, "REVERT_HEAD")?;
        if in_revert || is_conflict_text(&detail) {
            let _ = self.run_raw(worktree_path, &["revert", "--abort"], None, &[]);
            return Err(GitError::RevertConflict {
                commit: merge_commit.to_owned(),
                worktree: worktree_path.to_path_buf(),
                detail,
            });
        }

        Err(GitError::CommandFailed {
            args: vec![
                String::from("revert"),
                String::from("--no-edit"),
                String::from("-m"),
                String::from("1"),
                merge_commit.to_owned(),
            ],
            status: out.status.code(),
            stderr: detail,
        })
    }

    /// Returns whether `remote` is configured in this repository.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if spawning `git` fails.
    pub fn remote_exists(&self, remote: &str) -> Result<bool, GitError> {
        let out = self.run_raw(&self.repo_dir, &["remote", "get-url", remote], None, &[])?;
        Ok(out.status.success())
    }

    /// Returns the remote OID for `reference`, or `Ok(None)` if absent on `remote`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git ls-remote` fails.
    pub fn remote_ref_oid(
        &self,
        remote: &str,
        reference: &str,
    ) -> Result<Option<String>, GitError> {
        let out = self.run_checked(&self.repo_dir, &["ls-remote", remote, reference])?;
        let text = String::from_utf8(out.stdout).map_err(|err| GitError::InvalidOutput {
            context: format!("remote_ref_oid({remote}, {reference})"),
            detail: err.to_string(),
        })?;
        let Some(first_line) = text.lines().find(|line| !line.is_empty()) else {
            return Ok(None);
        };
        let Some((oid, _)) = first_line.split_once('\t') else {
            return Err(GitError::InvalidOutput {
                context: format!("remote_ref_oid({remote}, {reference})"),
                detail: format!("unexpected ls-remote line: {first_line}"),
            });
        };
        Ok(Some(oid.to_owned()))
    }

    /// Fetches `remote_ref` into `local_mirror_ref`, pruning the mirror if absent remotely.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git ls-remote` or `git fetch` fails.
    pub fn remote_fetch_ref(
        &self,
        remote: &str,
        remote_ref: &str,
        local_mirror_ref: &str,
    ) -> Result<Option<String>, GitError> {
        if self.remote_ref_oid(remote, remote_ref)?.is_none() {
            let _ = self.delete_ref_if_exists(local_mirror_ref);
            return Ok(None);
        }
        let refspec = format!("+{remote_ref}:{local_mirror_ref}");
        self.run_checked(&self.repo_dir, &["fetch", "--quiet", remote, &refspec])?;
        self.ref_oid(local_mirror_ref)
    }

    /// Fetches all remote claims into `refs/symphony/remote/<remote>/claims/*`, pruning stale mirrors.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git ls-remote` or `git fetch` fails.
    pub fn remote_fetch_claims(&self, remote: &str) -> Result<(), GitError> {
        let ls_out = self.run_checked(
            &self.repo_dir,
            &["ls-remote", remote, "refs/symphony/claims/*"],
        )?;
        let mirror_prefix = format!("refs/symphony/remote/{remote}/claims/");
        if ls_out.stdout.is_empty() {
            for stale in self.list_refs(&[&mirror_prefix])? {
                let _ = self.delete_ref_if_exists(&stale.reference);
            }
            return Ok(());
        }
        let refspec = format!("+refs/symphony/claims/*:{mirror_prefix}*");
        self.run_checked(
            &self.repo_dir,
            &["fetch", "--quiet", "--prune", remote, &refspec],
        )?;
        Ok(())
    }

    /// Fetches `refs/symphony/admission` into `refs/symphony/remote/<remote>/admission`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if `git fetch` fails.
    pub fn remote_fetch_admission(&self, remote: &str) -> Result<Option<String>, GitError> {
        let mirror = format!("refs/symphony/remote/{remote}/admission");
        self.remote_fetch_ref(remote, ADMISSION_REF, &mirror)
    }

    /// Atomically pushes ref updates to `remote` using `--atomic` and `--force-with-lease`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::RemoteCasConflict`] when a lease check fails.
    pub fn remote_push_atomic_cas(
        &self,
        remote: &str,
        updates: &[RemoteCasUpdate],
    ) -> Result<(), GitError> {
        if updates.is_empty() {
            return Ok(());
        }

        let mut args = vec![
            String::from("push"),
            String::from("--quiet"),
            String::from("--atomic"),
        ];
        for update in updates {
            let lease = match update.expected_remote_oid.as_deref() {
                Some(oid) if !self.object_format.is_zero_oid(oid) => {
                    format!("--force-with-lease={}:{oid}", update.remote_ref)
                }
                _ => format!("--force-with-lease={}:", update.remote_ref),
            };
            args.push(lease);
        }
        args.push(remote.to_owned());
        for update in updates {
            let src = update.source.as_deref().unwrap_or("");
            args.push(format!("{src}:{}", update.remote_ref));
        }

        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.run_raw(&self.repo_dir, &arg_refs, None, &[])?;
        if out.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if is_remote_cas_stderr(&stderr) {
            let primary_ref = updates
                .first()
                .map_or_else(String::new, |u| u.remote_ref.clone());
            return Err(GitError::RemoteCasConflict {
                remote: remote.to_owned(),
                reference: primary_ref,
                detail: stderr,
            });
        }

        Err(GitError::CommandFailed {
            args,
            status: out.status.code(),
            stderr,
        })
    }

    /// Atomically pushes a newly created claim ref expecting it absent on `remote`.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::RemoteCasConflict`] if the claim already exists on `remote`.
    pub fn remote_try_push_claim_cas(&self, remote: &str, claim_ref: &str) -> Result<(), GitError> {
        let update = RemoteCasUpdate {
            source: Some(claim_ref.to_owned()),
            remote_ref: claim_ref.to_owned(),
            expected_remote_oid: None,
        };
        self.remote_push_atomic_cas(remote, &[update])
    }

    /// Atomically pushes a claim ref and advances `refs/symphony/admission` via CAS.
    ///
    /// On success, updates the local mirror `refs/symphony/remote/<remote>/admission`
    /// and returns the new admission commit OID.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::RemoteCasConflict`] if either lease fails.
    pub fn remote_try_push_claim_with_admission_cas(
        &self,
        remote: &str,
        claim_ref: &str,
        new_admission_json: &str,
        expected_admission_oid: Option<&str>,
        commit_msg: &str,
    ) -> Result<String, GitError> {
        let new_adm_oid =
            self.build_json_commit(new_admission_json, expected_admission_oid, commit_msg)?;
        let updates = [
            RemoteCasUpdate {
                source: Some(claim_ref.to_owned()),
                remote_ref: claim_ref.to_owned(),
                expected_remote_oid: None,
            },
            RemoteCasUpdate {
                source: Some(new_adm_oid.clone()),
                remote_ref: String::from(ADMISSION_REF),
                expected_remote_oid: expected_admission_oid.map(str::to_owned),
            },
        ];

        self.remote_push_atomic_cas(remote, &updates)?;

        let mirror = format!("refs/symphony/remote/{remote}/admission");
        let _ = self.run_raw(
            &self.repo_dir,
            &["update-ref", &mirror, &new_adm_oid],
            None,
            &[],
        );
        Ok(new_adm_oid)
    }

    /// Deletes a remote claim ref with `--force-with-lease` and prunes its local mirror.
    ///
    /// Returns `Ok(true)` if the remote claim was deleted or already absent, and
    /// `Ok(false)` if the remote ref moved concurrently and was left untouched.
    ///
    /// # Errors
    ///
    /// Returns [`GitError`] if inspecting the remote fails.
    pub fn remote_try_delete_claim_cas(
        &self,
        remote: &str,
        claim_ref: &str,
        expected_oid: &str,
    ) -> Result<bool, GitError> {
        let deleted = if self.remote_ref_oid(remote, claim_ref)?.is_some() {
            let update = RemoteCasUpdate {
                source: None,
                remote_ref: claim_ref.to_owned(),
                expected_remote_oid: Some(expected_oid.to_owned()),
            };
            match self.remote_push_atomic_cas(remote, &[update]) {
                Ok(()) => true,
                Err(GitError::RemoteCasConflict { .. }) => false,
                Err(other) => return Err(other),
            }
        } else {
            true
        };

        if let Some(rel) = claim_ref.strip_prefix(CLAIMS_PREFIX) {
            let mirror = format!("refs/symphony/remote/{remote}/claims/{rel}");
            let _ = self.delete_ref_if_exists(&mirror);
        }

        Ok(deleted)
    }

    fn detect_object_format(&self) -> Result<ObjectFormat, GitError> {
        let out = self.run_raw(
            &self.repo_dir,
            &["rev-parse", "--show-object-format"],
            None,
            &[],
        )?;
        let raw = if out.status.success() {
            decode_utf8_trimmed(&out.stdout, "show-object-format")?
        } else {
            let cfg = self.run_raw(
                &self.repo_dir,
                &["config", "--get", "extensions.objectformat"],
                None,
                &[],
            )?;
            if cfg.status.success() {
                decode_utf8_trimmed(&cfg.stdout, "extensions.objectformat")?
            } else {
                String::from("sha1")
            }
        };

        match raw.as_str() {
            "" | "sha1" => Ok(ObjectFormat::Sha1),
            "sha256" => Ok(ObjectFormat::Sha256),
            other => Err(GitError::UsageOrEnv(UsageOrEnvError::InvalidInput {
                name: String::from("extensions.objectformat"),
                reason: format!("unsupported git object format '{other}'"),
            })),
        }
    }

    fn build_json_commit(
        &self,
        json_payload: &str,
        expected_old_oid: Option<&str>,
        commit_msg: &str,
    ) -> Result<String, GitError> {
        let normalized_payload = format!("{}\n", json_payload.trim_end_matches('\n'));
        let blob_out = self.run_raw(
            &self.repo_dir,
            &["hash-object", "-w", "--stdin"],
            Some(normalized_payload.as_bytes()),
            &[],
        )?;
        if !blob_out.status.success() {
            return Err(GitError::CommandFailed {
                args: vec![
                    String::from("hash-object"),
                    String::from("-w"),
                    String::from("--stdin"),
                ],
                status: blob_out.status.code(),
                stderr: String::from_utf8_lossy(&blob_out.stderr).into_owned(),
            });
        }
        let blob_oid = decode_utf8_trimmed(&blob_out.stdout, "hash-object")?;

        let tree_entry = format!("100644 blob {blob_oid}\tpayload.json\n");
        let tree_out = self.run_raw(
            &self.repo_dir,
            &["mktree"],
            Some(tree_entry.as_bytes()),
            &[],
        )?;
        if !tree_out.status.success() {
            return Err(GitError::CommandFailed {
                args: vec![String::from("mktree")],
                status: tree_out.status.code(),
                stderr: String::from_utf8_lossy(&tree_out.stderr).into_owned(),
            });
        }
        let tree_oid = decode_utf8_trimmed(&tree_out.stdout, "mktree")?;

        let commit_date = self.clock.commit_date();
        let mut commit_args = vec!["commit-tree", tree_oid.as_str(), "-m", commit_msg];
        if let Some(old_oid) = expected_old_oid
            && !self.object_format.is_zero_oid(old_oid)
        {
            commit_args.push("-p");
            commit_args.push(old_oid);
        }

        let envs = [
            ("GIT_AUTHOR_NAME", AUTHOR_NAME),
            ("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL),
            ("GIT_AUTHOR_DATE", commit_date.as_str()),
            ("GIT_COMMITTER_NAME", AUTHOR_NAME),
            ("GIT_COMMITTER_EMAIL", AUTHOR_EMAIL),
            ("GIT_COMMITTER_DATE", commit_date.as_str()),
        ];
        let commit_out = self.run_raw(&self.repo_dir, &commit_args, None, &envs)?;
        if !commit_out.status.success() {
            return Err(GitError::CommandFailed {
                args: commit_args.into_iter().map(str::to_owned).collect(),
                status: commit_out.status.code(),
                stderr: String::from_utf8_lossy(&commit_out.stderr).into_owned(),
            });
        }
        decode_utf8_trimmed(&commit_out.stdout, "commit-tree")
    }

    fn update_ref_cas(
        &self,
        reference: &str,
        new_oid: &str,
        expected_old_oid: &str,
    ) -> Result<(), GitError> {
        let out = self.run_raw(
            &self.repo_dir,
            &["update-ref", reference, new_oid, expected_old_oid],
            None,
            &[],
        )?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if is_cas_stderr(&stderr) {
            return Err(GitError::CasConflict {
                reference: reference.to_owned(),
                expected_oid: expected_old_oid.to_owned(),
                detail: stderr,
            });
        }
        Err(GitError::CommandFailed {
            args: vec![
                String::from("update-ref"),
                reference.to_owned(),
                new_oid.to_owned(),
                expected_old_oid.to_owned(),
            ],
            status: out.status.code(),
            stderr,
        })
    }

    fn update_ref_cas_with_verify(
        &self,
        reference: &str,
        new_oid: &str,
        expected_old_oid: &str,
        verify_refs: &[(&str, &str)],
    ) -> Result<(), GitError> {
        let mut script = Vec::new();
        for (verify_ref, verify_oid) in verify_refs {
            script.extend_from_slice(b"verify ");
            script.extend_from_slice(verify_ref.as_bytes());
            script.push(0);
            script.extend_from_slice(verify_oid.as_bytes());
            script.push(0);
        }
        script.extend_from_slice(b"update ");
        script.extend_from_slice(reference.as_bytes());
        script.push(0);
        script.extend_from_slice(new_oid.as_bytes());
        script.push(0);
        script.extend_from_slice(expected_old_oid.as_bytes());
        script.push(0);

        let out = self.run_raw(
            &self.repo_dir,
            &["update-ref", "--stdin", "-z"],
            Some(&script),
            &[],
        )?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if is_cas_stderr(&stderr) {
            let (failed_ref, failed_oid) = verify_refs
                .iter()
                .find(|(vref, _)| stderr.contains(*vref))
                .copied()
                .unwrap_or((reference, expected_old_oid));
            return Err(GitError::CasConflict {
                reference: failed_ref.to_owned(),
                expected_oid: failed_oid.to_owned(),
                detail: stderr,
            });
        }
        Err(GitError::CommandFailed {
            args: vec![
                String::from("update-ref"),
                String::from("--stdin"),
                String::from("-z"),
            ],
            status: out.status.code(),
            stderr,
        })
    }

    fn delete_ref_if_exists(&self, reference: &str) -> Result<(), GitError> {
        if self.ref_exists(reference)? {
            let _ = self.run_raw(&self.repo_dir, &["update-ref", "-d", reference], None, &[])?;
        }
        Ok(())
    }

    fn has_git_state_ref(&self, dir: &Path, name: &str) -> Result<bool, GitError> {
        let out = self.run_raw(dir, &["rev-parse", "--verify", "--quiet", name], None, &[])?;
        Ok(out.status.success())
    }

    fn run_stdout_trimmed(&self, dir: &Path, args: &[&str]) -> Result<String, GitError> {
        let out = self.run_checked(dir, args)?;
        decode_utf8_trimmed(&out.stdout, args.first().copied().unwrap_or("git"))
    }

    fn run_checked(&self, dir: &Path, args: &[&str]) -> Result<Output, GitError> {
        let out = self.run_raw(dir, args, None, &[])?;
        if out.status.success() {
            return Ok(out);
        }
        Err(GitError::CommandFailed {
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            status: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn run_checked_os(&self, dir: &Path, args: &[OsString]) -> Result<Output, GitError> {
        let mut cmd = self.command();
        cmd.current_dir(dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path_env) = &self.path_env {
            cmd.env("PATH", path_env);
        }
        if dir == self.repo_dir {
            self.git_env.apply_git_dir_only(&mut cmd);
        } else {
            GitEnvOverrides::clear_for_other_worktree(&mut cmd);
        }
        let out = cmd.output().map_err(|err| map_spawn_error(err, "git"))?;
        if out.status.success() {
            return Ok(out);
        }
        Err(GitError::CommandFailed {
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            status: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn run_raw(
        &self,
        dir: &Path,
        args: &[&str],
        stdin_bytes: Option<&[u8]>,
        extra_env: &[(&str, &str)],
    ) -> Result<Output, GitError> {
        let mut cmd = self.command();
        cmd.current_dir(dir)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path_env) = &self.path_env {
            cmd.env("PATH", path_env);
        }
        if dir == self.repo_dir {
            self.git_env.apply(&mut cmd);
        } else {
            GitEnvOverrides::clear_for_other_worktree(&mut cmd);
        }
        for (key, val) in extra_env {
            cmd.env(key, val);
        }

        if let Some(input) = stdin_bytes {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn().map_err(|err| map_spawn_error(err, "git"))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(input).map_err(|source| GitError::Io {
                    context: format!("write stdin to git {}", args.join(" ")),
                    source,
                })?;
            }
            child.wait_with_output().map_err(|source| GitError::Io {
                context: format!("wait for git {}", args.join(" ")),
                source,
            })
        } else {
            cmd.stdin(Stdio::null());
            cmd.output().map_err(|err| map_spawn_error(err, "git"))
        }
    }
}

fn map_spawn_error(err: io::Error, binary: &str) -> GitError {
    if err.kind() == io::ErrorKind::NotFound {
        GitError::UsageOrEnv(UsageOrEnvError::MissingBinary {
            binary: binary.to_owned(),
            hint: String::from("install git and ensure git is on PATH"),
        })
    } else {
        GitError::Io {
            context: format!("spawn {binary}"),
            source: err,
        }
    }
}

fn decode_utf8_trimmed(bytes: &[u8], context: &str) -> Result<String, GitError> {
    let text = std::str::from_utf8(bytes).map_err(|err| GitError::InvalidOutput {
        context: context.to_owned(),
        detail: err.to_string(),
    })?;
    Ok(text.trim().to_owned())
}

fn combine_output(out: &Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    match (stdout.trim(), stderr.trim()) {
        ("", err) => err.to_owned(),
        (out_s, "") => out_s.to_owned(),
        (out_s, err) => format!("{err}\n{out_s}"),
    }
}

fn is_cas_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("not a valid ref") || lower.contains("invalid ref") {
        return false;
    }
    lower.contains("cannot lock ref")
        || lower.contains("reference already exists")
        || lower.contains("but expected")
        || lower.contains("unable to create")
        || lower.contains("file exists")
}

fn is_remote_cas_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("stale info")
        || lower.contains("rejected")
        || lower.contains("atomic push failed")
        || lower.contains("failed to push some refs")
        || lower.contains("non-fast-forward")
}

fn is_conflict_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("conflict")
        || lower.contains("automatic merge failed")
        || lower.contains("could not revert")
}

/// Parses NUL-delimited `git worktree list --porcelain -z` output.
fn parse_worktree_porcelain_z(raw: &[u8]) -> Result<Vec<WorktreeInfo>, GitError> {
    let mut result = Vec::new();
    let mut current: Option<WorktreeInfo> = None;

    for token in raw.split(|b| *b == 0) {
        if token.is_empty() {
            if let Some(info) = current.take() {
                result.push(info);
            }
            continue;
        }
        let line = std::str::from_utf8(token).map_err(|err| GitError::InvalidOutput {
            context: String::from("worktree list --porcelain -z"),
            detail: err.to_string(),
        })?;
        if let Some(path_str) = line.strip_prefix("worktree ") {
            if let Some(prev) = current.take() {
                result.push(prev);
            }
            current = Some(WorktreeInfo {
                path: PathBuf::from(path_str),
                head: None,
                checkout: WorktreeCheckout::Detached,
                locked: false,
                prunable: false,
            });
            continue;
        }

        if let Some(info) = current.as_mut() {
            apply_worktree_field(info, line);
        }
    }

    if let Some(info) = current {
        result.push(info);
    }
    Ok(result)
}

fn apply_worktree_field(info: &mut WorktreeInfo, line: &str) {
    if let Some(oid) = line.strip_prefix("HEAD ") {
        info.head = Some(oid.to_owned());
    } else if let Some(bref) = line.strip_prefix("branch ") {
        let name = bref.strip_prefix("refs/heads/").unwrap_or(bref).to_owned();
        info.checkout = WorktreeCheckout::Branch {
            name,
            full_ref: bref.to_owned(),
        };
    } else if line == "bare" {
        info.checkout = WorktreeCheckout::Bare;
    } else if line == "detached" {
        info.checkout = WorktreeCheckout::Detached;
    } else if line == "locked" || line.starts_with("locked ") {
        info.locked = true;
    } else if line == "prunable" || line.starts_with("prunable ") {
        info.prunable = true;
    }
}

/// Canonicalizes `path` if it exists, or canonicalizes the deepest existing
/// ancestor and re-appends the remaining lexical components.
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut missing_tail = Vec::new();
    let mut cursor = path;
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            break;
        };
        missing_tail.push(name.to_owned());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    let mut base = fs::canonicalize(cursor).unwrap_or_else(|_| normalize_lexical(cursor));
    for segment in missing_tail.into_iter().rev() {
        base.push(segment);
    }
    base
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
