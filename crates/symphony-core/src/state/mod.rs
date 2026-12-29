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
    AncestryProbe, BoardedCommitCheck, EjectInput, EjectTransition, FlipTrainInput,
    FlipTrainTransition, MarkLandedAncestryPlan, MarkLandedInput, MarkLandedTransition,
    ReconcileInput, ReconcileTransition, RecordReviewInput, RecordReviewTransition, apply_eject,
    apply_flip_train, apply_mark_landed, apply_reconcile, apply_record_review,
    compute_train_review_status, find_reviewable_train, plan_mark_landed_ancestry,
    validate_eject_boarding, validate_mark_landed_review_gate, verify_mark_landed_ancestry,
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
    VerifiedTipEvidence, apply_merge_to_train, apply_park, apply_reclaim, apply_unpark,
    build_claim_transition, plan_claim_next, validate_board_preconditions, validate_verified_tip,
};
