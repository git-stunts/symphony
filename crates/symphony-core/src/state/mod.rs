//! Pure concert state-machine transitions (`init`, `refresh-dag`, `claim-next`,
//! `merge-to-train`, `park`, `unpark`, `reclaim`, `flip-train`, `mark-landed`, `eject`,
//! `reconcile`, and `discoveries`).

pub mod concert;
pub mod conductor;
pub mod discovery;
pub mod train_limits;
pub mod worker;

pub use concert::{
    BoardedIssueSpec, InitInput, InitTransition, RefreshDagInput, RefreshDagTransition,
    apply_refresh_dag, init_concert, resolve_issue_selector,
};
pub use conductor::{
    EjectInput, EjectTransition, FlipTrainInput, FlipTrainTransition, MarkLandedInput,
    MarkLandedTransition, ReconcileInput, ReconcileTransition, apply_eject, apply_flip_train,
    apply_mark_landed, apply_reconcile, validate_eject_boarding,
};
pub use discovery::{
    DiscoveryAddInput, DiscoveryAddTransition, DiscoveryFilter, DiscoveryResolveInput,
    DiscoveryResolveTransition, apply_discovery_add, apply_discovery_resolve, filter_discoveries,
};
pub use train_limits::{
    NumstatEntry, TrainDiffSummary, parse_numstat_z, parse_positive_train_limit,
    summarize_cumulative_diff, train_caps_reached, validate_train_limits,
};
pub use worker::{
    ClaimNextInput, ClaimTransition, MergeToTrainInput, MergeToTrainTransition, ParkInput,
    ParkTransition, ReclaimInput, ReclaimTransition, UnparkInput, UnparkTransition,
    apply_merge_to_train, apply_park, apply_reclaim, apply_unpark, plan_claim_next,
    validate_board_preconditions,
};
