//! Domain value types, validated identifiers, and wire-compatible JSON codecs.

pub mod claim;
pub mod dag;
pub mod discovery;
pub mod identifiers;
pub mod review;
pub mod state;

pub use claim::{
    AdmissionLedger, ClaimPayload, MeterRequest, PendingMergeIntent, normalize_meters,
};
pub use dag::{
    AdmissionNode, DagAdmission, DagContainer, DagEdge, DagEdges, DagNode, DagSource, TaskaliskDag,
};
pub use discovery::{DiscoveriesContainer, DiscoveryTicket};
pub use identifiers::{
    ConcertId, DiscoveryKind, DiscoveryStatus, IssueId, IssueSelector, ObjectFormat, Oid, RefSlug,
    RepoSlug, TrainSlug, normalize_issue_key, parse_max_in_flight_trains, parse_semaphore_capacity,
};
pub use review::{
    DEFAULT_REQUIRED_REVIEWER, ReviewPolicy, ReviewVerdict, TrainReviewRecord, TrainReviewStatus,
};
pub use state::{
    ConcertState, DEFAULT_MAX_IN_FLIGHT_TRAINS, DEFAULT_TRAIN_MAX_ISSUES, EjectedTaskRecord,
    EjectionHold, EjectionHoldStatus, ParkedTask, ReconciledTaskRecord, TrainInfo,
    TrainIssueRecord, TrainLimits,
};
