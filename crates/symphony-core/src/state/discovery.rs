//! Pure discovery queue operations: `discoveries`, `discovery-add`, and `discovery-resolve`.

use crate::error::DomainError;
use crate::model::{
    ConcertState, DiscoveriesContainer, DiscoveryKind, DiscoveryStatus, DiscoveryTicket, IssueId,
};

/// Filter predicate for listing discovery tickets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryFilter {
    /// Return all tickets regardless of status.
    All,
    /// Return only open tickets.
    Open,
    /// Return only resolved tickets.
    Resolved,
}

/// Input for adding a discovery ticket (`discovery-add`).
#[derive(Debug, Clone)]
pub struct DiscoveryAddInput {
    /// Optional canonical issue associated with the discovery.
    pub issue: Option<IssueId>,
    /// Discovery kind (`failed`, `missing-edge`, `new-task`, `blocked`).
    pub kind: DiscoveryKind,
    /// Human-readable description.
    pub reason: String,
    /// Optional attached evidence text.
    pub evidence: Option<String>,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_discovery_add`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryAddTransition {
    /// Updated concert state with incremented epoch.
    pub state: ConcertState,
    /// Updated discoveries queue with the new ticket appended.
    pub discoveries: DiscoveriesContainer,
    /// Newly created discovery ticket.
    pub ticket: DiscoveryTicket,
}

/// Input for resolving a discovery ticket (`discovery-resolve`).
#[derive(Debug, Clone)]
pub struct DiscoveryResolveInput {
    /// Ticket identifier to resolve (e.g. `D-001`).
    pub ticket_id: String,
    /// Resolution summary text.
    pub resolution: String,
    /// Deterministic UTC ISO-8601 timestamp.
    pub now: String,
}

/// Output of [`apply_discovery_resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryResolveTransition {
    /// Updated concert state with incremented epoch.
    pub state: ConcertState,
    /// Updated discoveries queue with the ticket marked resolved.
    pub discoveries: DiscoveriesContainer,
    /// Resolved discovery ticket.
    pub ticket: DiscoveryTicket,
}

/// Filters discovery tickets by [`DiscoveryFilter`].
pub fn filter_discoveries(
    discoveries: &DiscoveriesContainer,
    filter: DiscoveryFilter,
) -> Vec<&DiscoveryTicket> {
    discoveries
        .tickets
        .iter()
        .filter(|t| match filter {
            DiscoveryFilter::All => true,
            DiscoveryFilter::Open => t.status == DiscoveryStatus::Open,
            DiscoveryFilter::Resolved => t.status == DiscoveryStatus::Resolved,
        })
        .collect()
}

/// Applies a pure `discovery-add` transition.
pub fn apply_discovery_add(
    state: &ConcertState,
    discoveries: &DiscoveriesContainer,
    input: &DiscoveryAddInput,
) -> DiscoveryAddTransition {
    let ticket_id = discoveries.next_ticket_id();
    let ticket = DiscoveryTicket {
        id: ticket_id,
        issue: input.issue.as_ref().map(|i| i.as_str().to_owned()),
        issue_num: input.issue.as_ref().map(IssueId::number),
        kind: input.kind,
        reason: input.reason.clone(),
        evidence: input.evidence.clone().filter(|s| !s.is_empty()),
        branch: None,
        impacted_downstream: None,
        impacted_merged: None,
        impacted_claimed: None,
        impacted_foreign_claimed: None,
        status: DiscoveryStatus::Open,
        created_at: input.now.clone(),
        resolved_at: None,
        resolution: None,
    };

    let mut next_disc = discoveries.clone();
    next_disc.next_seq = next_disc.next_seq.saturating_add(1);
    next_disc.tickets.push(ticket.clone());

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);

    DiscoveryAddTransition {
        state: next_state,
        discoveries: next_disc,
        ticket,
    }
}

/// Applies a pure `discovery-resolve` transition.
///
/// # Errors
///
/// Returns [`DomainError::DiscoveryNotFound`] if `input.ticket_id` is not present.
pub fn apply_discovery_resolve(
    state: &ConcertState,
    discoveries: &DiscoveriesContainer,
    input: &DiscoveryResolveInput,
) -> Result<DiscoveryResolveTransition, DomainError> {
    let mut next_disc = discoveries.clone();
    let mut resolved = None;
    for ticket in &mut next_disc.tickets {
        if ticket.id == input.ticket_id {
            ticket.status = DiscoveryStatus::Resolved;
            ticket.resolution = Some(input.resolution.clone());
            ticket.resolved_at = Some(input.now.clone());
            resolved = Some(ticket.clone());
            break;
        }
    }

    let Some(ticket) = resolved else {
        return Err(DomainError::DiscoveryNotFound {
            concert_id: state.concert_id.as_str().to_owned(),
            ticket_id: input.ticket_id.clone(),
        });
    };

    let mut next_state = state.clone();
    next_state.epoch = next_state.epoch.saturating_add(1);
    next_state.updated_at.clone_from(&input.now);

    Ok(DiscoveryResolveTransition {
        state: next_state,
        discoveries: next_disc,
        ticket,
    })
}
