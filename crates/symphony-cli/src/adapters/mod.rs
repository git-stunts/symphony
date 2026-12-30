//! External-process and system adapters for `git-symphony`.
//!
//! Each submodule wraps one boundary (`git`, `git-locks`, `taskalisk`, or UTC
//! clock) using explicit argument arrays with zero shell interpolation.

pub mod clock;
pub mod error;
pub mod git;
pub mod locks;
pub mod taskalisk;

pub(crate) mod mini_json;

pub use clock::ClockAdapter;
pub use error::{
    ClockError, EXIT_DOMAIN, EXIT_USAGE_OR_ENV, GitError, LockError, TaskaliskError,
    UsageOrEnvError,
};
pub use git::{
    GitAdapter, GitEnvOverrides, JsonRefEntry, ObjectFormat, RefEntry, RemoteCasUpdate,
    WorktreeAddSpec, WorktreeCheckout, WorktreeInfo, WorktreeRemoveMode,
};
pub use locks::{LockAdapter, LockConfig, LockGuard, LockRequest, LockWait};
pub use taskalisk::{TaskaliskAdapter, TaskaliskPlanOutput, TaskaliskPlanRequest};
