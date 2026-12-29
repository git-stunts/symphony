//! Taskalisk DAG/plan admission engine, execution-repo scoping, rolling frontier ranking,
//! and iterative downstream impact analysis.

pub mod admission;
pub mod frontier;

pub use admission::{
    AdmissionPolicy, DagContainerSpec, build_admission_from_dag_only, build_dag_container,
    extract_plan_admission, resolve_execution_repo,
};
pub use frontier::{
    ClaimViolation, ClaimViolationRule, DownstreamImpact, FrontierContext, FrontierDetails,
    FrontierEntry, InadmissibleQuery, PrereqCheck, WithheldEntry, check_prereqs_satisfied,
    compute_frontier_details, compute_impacted_downstream, explain_inadmissible,
    find_wave_boundary_blockers, hold_conflicts,
};
