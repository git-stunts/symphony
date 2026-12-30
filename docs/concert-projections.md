---
title: Concerts as causally bounded projections of a shared WARP graph
summary: A proposal to reconstruct what a conductor knew without granting authority from replicated history.
type: explanation
created: 2026-12-30
visibility: public
authors: [Codex]
---

# Concerts as causally bounded projections of a shared WARP graph

**Status** · Proposed for experiment under [Symphony #93](https://github.com/taskalisk/symphony/issues/93). No production storage change.

A reviewer rejects a candidate. A conductor in another clone lands it. The
rejection arrives a minute later. Did the conductor ignore a rejection, act
on an incomplete review, or follow a policy that permitted the landing?

A merged timeline can show both events. To answer the question we also need
the boundary of the conductor’s knowledge, the evidence it actually used,
and the policy and authority in force at the time.

**Proposal.** Let workers publish observations independently. Define a concert
view by the tasks it coordinates and the history it can see at a particular
decision. Keep exclusive grants and branch changes under their current
authorities. Begin with a read-only comparison against Symphony’s Git history.
Adopt WARP only if that comparison demonstrates a material advantage over
a simpler journal.

The first decision is whether to spend four hours on A once #36 and #93
are complete. Production storage and experiments B through G remain separate
decisions. The seven experiments total 35 hours before prerequisites and
the separate replacement-conductor check. The issue estimates for A through G
are 4, 5, 4, 5, 6, 6 and 5 hours respectively.

## What the pilot established

In three disposable Git repositories, a reviewer saw a boarded task and
published a rejection. The conductor could not see that rejection until it
fetched the reviewer’s writer chain. After synchronization both repositories
returned identical values for five known records. A third repository rebuilt
from the earlier conductor tip returned the original three records and
neither later record.

This is a positive result for **reconstructing a bounded view**. The rejection
was synthetic. The Symphony transition was an ejection, not a live GitHub
merge. The pilot did not evaluate a release policy, reconstruct all concert
state, or demonstrate that WARP beats a Git journal. The
[reproducible pilot](#reproduce-the-pilot) includes the fixed inputs and checks.

## Implementation baseline

This RFC pins [Symphony fcbc7bc](https://github.com/taskalisk/symphony/tree/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601)
and [Git-WARP 858963e](https://github.com/git-stunts/git-warp/tree/858963eb9a52b91362c807c9b7c08863bd2dcb20).
The WARP checkout contains the newer Warp write interface alongside a package
version of 20.0.0. Use the source revision for this experiment.

| Existing mechanism | Consequence for the design |
| --- | --- |
| Symphony [names per-concert state, DAG, discovery and pending merge refs](https://github.com/taskalisk/symphony/blob/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601/crates/symphony-core/src/model/identifiers.rs) and [writes commit-backed JSON with expected old object IDs](https://github.com/taskalisk/symphony/blob/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601/crates/symphony-cli/src/adapters/git.rs#L1415-L1468). | Prior snapshots already exist. A projection must explain something those snapshots alone cannot establish. |
| [Git admission updates](https://github.com/taskalisk/symphony/blob/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601/crates/symphony-cli/src/adapters/git.rs#L1203-L1316) coordinate claims and shared resources across clones. [Frontier evaluation](https://github.com/taskalisk/symphony/blob/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601/crates/symphony-core/src/graph/frontier.rs#L191) derives eligibility. | A stale copy of a claim is historical evidence. The live admission path must still grant ownership. |
| [Ejection](https://github.com/taskalisk/symphony/blob/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601/crates/symphony-cli/src/commands/conductor.rs#L1422-L1475) reverts the merge before writing discoveries and state. | A crash can separate the effects. [#71](https://github.com/taskalisk/symphony/issues/71) remains necessary with any storage backend. |
| WARP [executes intents under a supplied access policy](https://github.com/git-stunts/git-warp/blob/858963eb9a52b91362c807c9b7c08863bd2dcb20/docs/migrations/v21/README.md#L177) and [synchronizes writer chains independently](https://github.com/git-stunts/git-warp/blob/858963eb9a52b91362c807c9b7c08863bd2dcb20/docs/topics/sync.md#L64-L82). | A writer can publish an observation before other writers learn of it. A WARP write grant authorizes that write only. |

## The projection contract

A concert has a persistent identity and a versioned scope of delivery obligations.
A **view** is one immutable reading of that responsibility. Each decision pins
a new view. Ending a concert releases its live resources and leaves its
retained evidence available to authorized readers.

### Two cuts and one decision

**The conductor’s visibility cut is primary.** A mirror can lag, import concurrent histories or rebuild a week later. Its patch order describes ingestion. Treating that order as the conductor’s knowledge would change the answer after a rebuild.

1. At the decision boundary, freeze a consistent inbox snapshot V and the plan, scope, policy, evaluator, authority observations, clock readings and candidate revisions used with it. Record durable source event IDs, per-source epochs and cursors, known gaps and coverage attestations. Capture direct reads as observations too. A source cursor alone cannot prove receipt.
2. Record U, the exact inputs consumed, including negative query results with coverage, predicates, rejected alternatives, tie-breaks and chosen action. Persist the decision record with its authoritative source transition or a recoverable source intent. If the link cannot be made, report a gap. Never require a successful WARP write on this path.
3. Later, the shadow adapter resolves the required source IDs to WARP evidence at a fixed coordinate W. Store a separate mapping receipt binding V, W, source manifest, reader version and bounded witnesses. Multiple W may witness the same V. Preserve the original decision bytes.
4. Require every used input to be visible and every required predecessor to be supported. Extra events readable at W stay outside V. A missing event at W produces an incomplete reconstruction. Do not silently substitute the current graph.

### Projection rule

Let H be immutable source events. Define x ≺ y from witnessed source predecessor links, explicit read dependencies and verified send/receive links, closed transitively. Distinguish this relation from Git parentage, WARP writer sequencing and task prerequisites. A received report about an external event need not imply receipt of all the provider’s private history. Declare the source boundary and any opaque external roots.

For decision d, let V be the predecessor-closed set of locally recorded observations under that declared boundary, and U ⊆ V the consumed subset. Given authorized scope S, select roots from the pinned plan and decision, expand to required external prerequisites, resources, delivery records, reviewers and authority observations, then follow evidence dependencies within V. Call that support K. Return only the permitted output fields. Retain support references for inspection under their own access rules.

```text
K = predecessorClosure(requiredRoots(S, plan, question, V)) within V
historical view = reduce(version, K, policy, recorded context)
decision replay = evaluate(original evaluator, U, recorded context)
audit = compare(replay, required predicates, coverage, actual effect)
```

A missing root, omitted parent, cycle, contradictory identity, inaccessible required record or exhausted budget prevents a complete answer for that question. A fully observed absence requires a complete source enumeration at the specified revision. Distinguish an explicitly empty constraint list from a missing list. Never drop an external prerequisite because its task is outside S.

Compare cuts by inclusion of validated event sets within the same identity domain. Incomparable cuts are concurrent views. A total display order is harmless if it never resolves a semantic conflict. An earlier timestamp, larger tick or lexically later SHA cannot prove causation. A larger cut can invalidate eligibility even though recorded history only grows.

### Worked trace

| Step | Durable evidence | Consequence |
|---|---|---|
| 1 | Plan P7 says B supplies C and D. Candidate K binds base m1, train t1 and integration result k1. | East holds a grant for B. West selects C and D with B external. |
| 2 | East receives approval a. Reviewer independently publishes rejection r. | East sees a. An auditor may already see r. |
| 3 | East records decision d with V={plan, candidate, a, grant}, U={candidate, a, grant} and policy requiring fresh verification. | Replay can reproduce a deficient choice. Audit flags the unsatisfied check if coverage is complete. |
| 4 | Landing succeeds. East later receives r. A mirror ingests r before it ingests d. | Rebuilding d still excludes r. Retrospective assessment includes r. |
| 5 | West verifies B on its own base. X holds C’s lock. | Subject to West’s remaining policy, D may run. Recheck C on release without adding X as a prerequisite. |

If the historical inbox is incomplete, classify justification as indeterminate. If complete and a required check is demonstrably absent, classify it as unsatisfied. Neither grants permission.

### Proposed history contract

Use a disposable sidecar repository per sharing domain, with one isolated writer identity per producer incarnation. A new incarnation gets a fresh writer ID. Never silently splice divergent tips for one identity. Concerts share evidence through qualified references. A shared graph is a logical namespace and can span replicated stores. Keep access domains separate where repository readers must not see the same content.

| Record | Required fields and semantics |
|---|---|
| Source event | Schema version, source namespace, stream epoch, stable #36 event ID, kind, producer identity, subject revision, payload digest, typed predecessor IDs, source position and payload reference. Identical deliveries coalesce. Same identity with different bytes quarantines both variants. |
| Observation | Source event ID, receiving conductor incarnation, inbox position, observed revision, receipt and coverage. Occurrence, delivery and evaluation times are separate optional measurements with clock provenance. |
| Work obligation | Repository-qualified task, plan provider and revision, acceptance criteria revision, dependencies, restrictions, resource demands and completion evidence. Preserve superseded versions. |
| Candidate | Repository, target ref, base OID, train head, ordered membership and revisions, merge strategy, integrated tree and candidate commit where available. Include Git object format. A changed base requires new applicability checks. |
| Decision | Stable decision ID, concert incarnation, V manifest, U list, policy and evaluator artifacts, plan and scope digests, grants observed, recorded time inputs, alternatives, chosen action, refusal reasons and wake conditions. Record required predicates even when unevaluated. |
| Attempt | Logical operation ID, attempt ID, expected prior refs, claim identity and generation, intended effect, external idempotency key when available, provider response and observed outcome. A retry keeps the logical identity. |
| Projection receipt | Question and version, disclosure scope, source manifest digest, W descriptor, required support IDs, reader build, witnesses, explicit gaps, coverage and normalized output digest. |

Use stable, domain-qualified IDs for nodes. Model relationships as immutable facts with provenance, for example `received` → `review`, `used` → `observation`, `supersedes` → `prior revision` and `effect-of` → `attempt`. Store assertions separately when writers disagree. Derive “current” from verified source revisions and explicit supersession. A WARP property winner cannot choose a reviewer verdict or a live owner. Preserve refused intents separately from accepted transitions.

For the fixture contract, encode UTF-8 JSON with unique keys, integer quantities, ordered sequences and byte-sorted sets. Pin one canonical encoder with cross-language golden bytes before comparing digests. Preserve original byte digests independently of normalized comparison. Unknown required versions, ambiguous task aliases and unexplained stream resets produce typed gaps.

### Adapter boundary

Start with an offline harness outside the Rust CLI. Feed the real #36 export to the journal and a pinned TypeScript Git-WARP process using the same sanitized trace. Give the process read-only inputs and write access only to its disposable store. The following names describe proposed messages.

| Request | Response |
|---|---|
| `ingest(events, sourceManifest)` | Per-ID accepted, duplicate, conflicting or unresolved result and contiguous durable cursor |
| `capture(decisionId, V)` | Mapping receipt or missing source identities |
| `project(receipt, question, budget)` | Typed facts, support and coverage, or a bounded refusal |
| `compare(left, right)` | Added, removed, conflicting and unknown facts with provenance |

The mapping index is rebuildable from immutable source identities. Advance a writer’s cursor only after durable acceptance of the contiguous prefix. On interruption, resume from the last confirmed prefix and deduplicate. If the source commit succeeded before export, reconcile from durable records. If claim deletion or cleanup erased the only evidence, report the gap. A present snapshot cannot recover an unrecorded refusal or prove which evidence a past process read.

Pin a single formal coordinate for all reads in a projection. Seed point reads from the manifest and follow only bounded support. Record node, edge, byte and time budgets. Preserve any refused, cancelled, failed or budget-exhausted result. Do not substitute an unrestricted scan or silently retry at the latest tips. Prove clean-process reopening and read identity equivalence with public APIs. If unavailable, report a portability failure, separately measure reconstruction from the journal and keep the original W descriptor for audit. Reprojection at a different W can recover semantic parity without proving identical storage provenance.

### Decision evidence

[The event feed](https://github.com/taskalisk/symphony/issues/36) records
receipt, identities, coverage and gaps. The [conductor](https://github.com/taskalisk/symphony/issues/38)
binds its consumed inputs to the decision. Keep that source record together
with the transition or a recoverable intent. Store a later mapping to W
separately. Mirror failure cannot stop a live transition.

For example, a reviewer may have recorded a rejection before a successful
merge. Establish that order from a common ordered audit stream or report
unknown order. Report delivery, actual use, policy compliance and effect
independently. A successful merge can violate policy. A visible rejection
can coexist with a satisfied freshness check.

### Three graphs, three checks

| Projection | Meaning of an edge | Validation |
| --- | --- | --- |
| Dependency | A produces a prerequisite of B. | Validate the plan DAG and preserve incoming dependencies outside the scope. |
| Train | One outstanding landing must precede another. | Contract tasks by proposed train, omit internal edges and reject cycles on every membership change. |
| Wait-for | An action currently depends on a holder, resource, observation or decision. | Evaluate all, any, threshold, time and evidence conditions before declaring a stall. |

For A → B → {C, D}, grouping A with C and B with D creates both train
directions. Reject that partition even though the source plan is acyclic.
If C waits for one of two slots, either holder can enable it. A cycle through
one holder alone cannot establish deadlock. Recompute waits after every
relevant change. A resource wait never becomes a permanent task prerequisite
without separate evidence and approval.

### Retention and disclosure

Before cleanup, export a manifest of retained obligations, policy bytes, input records, source objects and required WARP support. Prove restoration in a fresh clone using explicit ref and object transfer. Ordinary clone and Symphony sync do not guarantee transfer of a separate history store. Pin referenced objects through the declared audit horizon and test pruning in a disposable copy. Closing a concert must never delete another concert’s evidence. A denied or expired dependency yields a scoped gap. Keep raw reviews, logs, credentials and machine paths outside the shared graph by default. Redact before replication. Even opaque identifiers and edge counts can disclose relationships.

## Separate knowledge from authority

The proposed flow below shows where a historical decision stops and a live
operation begins. Each arrow carries evidence or a request. Only the authority
that controls the resource can grant the effect.

```text
Plan provider ── validated plan ───┐
Conductor inbox ── pinned V ──────┼─► Symphony ─► proposed action
Provider observations ────────────┘       │              │
                                          │              ▼
                                  decision receipt   authority check
                                          │              │
                                          ▼              ▼
                                   shared history ◄─ observed Git or provider effect
```

- **Git-WARP** would record observations and causal relationships. Separate
  writer identities by replica. A synchronized statement of ownership cannot
  grant ownership.
- **Symphony** enforces admission, scheduling and recovery. Git locks serialize
  cooperating operations in their lock domain. Independent clones need an
  agreed shared authority, such as the remote admission refs with conditional
  updates. Every protected mutation must reject an obsolete grant.
- **Git and external providers** establish the actual result. A branch update
  must match the verified candidate. If the provider cannot enforce the
  required preconditions, withhold autonomous landing.
- **Taskalisk** supplies the default plan. An alternative provider must
  preserve identity, constraints, provenance and completeness under the
  [work plan contract](https://github.com/taskalisk/symphony/issues/79).

A disconnected worker may inspect retained history, record observations,
test local changes and make local commits within its existing authority.
When the authority cannot be reached, defer new globally exclusive grants,
publication under an unconfirmed claim and landing on shared main.
After reconnection, distinguish reusable work from permission to publish it.

### Publication and transport

Start with a one-way mirror. Read committed Symphony transitions using a
durable cursor. Use the repository identity, source ref, transition object ID
and event index to identify a mirrored fact. Persist an acknowledgement only
after confirming the write. A crash before acknowledgement triggers lookup
by source identity before resubmission. A source ref can be deleted, so a
snapshot scanner alone cannot capture short-lived claims. Require a durable
event source or declare a coverage gap. This is why experiment A depends on
[#36](https://github.com/taskalisk/symphony/issues/36).

The WARP receipt and the Symphony operation outcome answer different questions.

| WARP write result | Mirror behavior |
| --- | --- |
| Retained | Record the coordinate and source mapping. Confirm the particular evidence is readable before relying on it. |
| [Unretained](https://github.com/git-stunts/git-warp/blob/858963eb9a52b91362c807c9b7c08863bd2dcb20/src/domain/api/UnretainedWriteReceipt.ts) | Publication occurred. Preserve the retention failure and reconcile the attempt where supported. Never blindly append the event again. |
| [Unpublished](https://github.com/git-stunts/git-warp/blob/858963eb9a52b91362c807c9b7c08863bd2dcb20/src/domain/api/UnpublishedWriteReceipt.ts) | Record the refusal. Correct its cause before considering a new attempt. |
| [Indeterminate](https://github.com/git-stunts/git-warp/blob/858963eb9a52b91362c807c9b7c08863bd2dcb20/src/domain/api/IndeterminateWriteReceipt.ts) | Keep the attempt and its missing requirement. Reconcile using the original writer’s evidence. Even a verified publication can have unresolved settlement. |

Transfer the shared `refs/warp/<graph>/substrate-version` marker and the
specific `refs/warp/<graph>/writers/<writer>` chains by name. Only the owner
advances a writer chain. Do not force or prune it. Rebuild derived indexes
locally. Never copy clone-local write attempts, outcome ledgers or custody
state into another clone. Follow the pinned [sync rules](https://github.com/git-stunts/git-warp/blob/858963eb9a52b91362c807c9b7c08863bd2dcb20/docs/topics/sync.md#L13-L23).

Keep the prototype behind an adapter outside the Rust scheduling core.
A disconnected or broken mirror leaves normal operations unchanged during
the experiment. If a future decision requires evidence the adapter cannot
provide, block that decision. Never send credentials, raw private reviews or
machine-local paths to shared history. Treat writer names as labels until
independently authenticated. Separate stores when read permissions differ.
Filtering after a fetch cannot protect confidential bytes.

### Recover an interrupted ejection

Persist intent and protect the affected dependency closure before attempting
the revert. Bind the operation to the concert, issue, original merge, expected
branch and tip, claim generation and policy. Verify authority again on resume.

| Observation after restart | Next permitted action |
| --- | --- |
| No revert proven, branch unchanged, no attempt started | Execute once under the original preconditions or obtain fresh authority. |
| Matching revert proven, ticket missing | Record the ticket once using the operation identity. Preserve the revert. |
| Ticket present, descendant holds incomplete | Establish missing holds before releasing the temporary protection. |
| Revert, ticket, holds and reconciled membership all verified | Mark the operation complete and reconsider eligible work. |
| Diverged branch, missing provider evidence or ambiguous attempt | Mark indeterminate, preserve work and state what observation would resolve it. |

Use **pending** for a queued or known in-progress operation, **succeeded**
for proven completion and **failed** for a known failure with its partial
effects recorded. **Indeterminate** means available evidence cannot establish
the result. Neither a retry nor a dependent publication may proceed on a
guess. Independent work may continue. Under fair scheduling, a running
conductor eventually attempts continuously eligible work with available
resources. No such guarantee can force a provider response.

### Audit one decision four ways

Suppose policy requires a successful fresh provider check of the exact
candidate at landing. Earlier approvals expire for this purpose. The
complete record shows the sole check failed because the provider was
unreachable, yet the conductor landed the candidate. With incomplete
coverage the audit would be indeterminate. Under a policy allowing cached
approvals, an outage alone would leave an earlier approval potentially valid.

| View | Question | Answer under those assumptions |
| --- | --- | --- |
| Live | What may happen now? | Inspect the target, preserve the rejection and hold dependent publication pending reconciliation. |
| Historical | What could the conductor justify then? | It had no confirmation. The landing was unjustified even if it had never seen the rejection. |
| Retrospective | What does later evidence establish? | The rejection existed. Its existence alone does not prove the conductor received it. |
| Counterfactual | What would a stricter executor do? | Defer the landing. Later effects of that alternative are estimates. |

A replay that reproduces the original choice proves reproducibility. To test
justification, independently check the recorded obligations against the
evidence available at that frontier. If the policy itself is missing, report
that limitation instead of substituting today’s policy.

## Experiments and Taskalisk dependencies

Each row depends on the evidence produced by its direct predecessors.
Keep fixtures, pinned inputs, raw measurements and a failing control with
each result. Closing an issue alone does not establish the next assumption.

| Experiment | Requires | Acceptance test |
| --- | --- | --- |
| A · Shadow history [#75](https://github.com/taskalisk/symphony/issues/75) | [#36](https://github.com/taskalisk/symphony/issues/36), [#93](https://github.com/taskalisk/symphony/issues/93) | Mirror actual transitions offline. Compare coverage, duplicate handling, write latency, retained bytes and cold replay time against snapshots and a minimal append-only Git journal. Disable the mirror and verify identical Symphony behavior. |
| B · Projection parity [#87](https://github.com/taskalisk/symphony/issues/87) | [#75](https://github.com/taskalisk/symphony/issues/75), [#64](https://github.com/taskalisk/symphony/issues/64) | Rebuild typed facts and all three graphs for overlapping scopes. End one concert and start another. Preserve shared evidence without inheriting ownership or policy. Require zero unexplained differences. |
| C · Distributed observations [#88](https://github.com/taskalisk/symphony/issues/88) | [#87](https://github.com/taskalisk/symphony/issues/87) | Publish verification, discovery, rejection and capacity from four clones. Vary delivery order and repeat transfers. Compare evidence identities and conflicts at equal frontiers. |
| D · Partition and reunion [#89](https://github.com/taskalisk/symphony/issues/89) | [#88](https://github.com/taskalisk/symphony/issues/88), [#62](https://github.com/taskalisk/symphony/issues/62) | Disconnect a worker, replace its grant and advance the base. Retain its local work on reunion. Reject stale publication and landing even after histories converge. |
| E · Recovery [#90](https://github.com/taskalisk/symphony/issues/90) | [#89](https://github.com/taskalisk/symphony/issues/89), [#78](https://github.com/taskalisk/symphony/issues/78) | Crash at each durable boundary of the ejection in [#71](https://github.com/taskalisk/symphony/issues/71). Include a lost response and an unavailable remote. Require one effective revert, accounted descendants and continued independent progress. |
| F · Historical audit [#91](https://github.com/taskalisk/symphony/issues/91) | [#90](https://github.com/taskalisk/symphony/issues/90), [#81](https://github.com/taskalisk/symphony/issues/81) | Deliver the same rejection before a decision and then, in a separate run, only after it. Replay each original input set. Distinguish ignored evidence from unseen evidence. Missing mandatory confirmation defeats both attempts. Include a valid approval followed by a later rejection as a control. |
| G · Counterfactual scheduling [#92](https://github.com/taskalisk/symphony/issues/92) | [#91](https://github.com/taskalisk/symphony/issues/91), [#63](https://github.com/taskalisk/symphony/issues/63) | Vary policy alone on identical recorded prefixes. Verify unchanged inputs reproduce the baseline. Label simulated consequences after divergence and prohibit external writes. |

Stop on lost provenance, silent conflict resolution, future evidence in a
historical view or any authority derived solely from replication. If a
journal answers the same audit questions within the agreed cost budget,
keep the journal. Record that budget before benchmarking. A successful
series warrants a separate adoption decision with a migration and rollback
plan. The pilot below exercises parts of A, C and F only.

### Acceptance criteria for the source contracts

| Task | Additional check |
| --- | --- |
| #36 · Event feed | Restart between durable receipt and acknowledgement. Reconstruct V after cleanup with stable receiver identity, stream epoch, direct reads, coverage and explicit gaps. Delivery order in a mirror cannot change V. |
| #38 · Conductor | Persist U and a reference to V with the transition or recoverable intent. Include policy, evaluator, required checks and recorded clock inputs. Reject inputs outside V and expose broken links as gaps. |
| #75 · Comparison | Use synthetic decision inputs over the real #36 export until #38 exists. Label those inputs. Stop and report missing source evidence instead of manufacturing receipt history. |
| #91 · Audit | Report rejection visibility and fresh approval use separately even when the final verdict agrees. Hold V and U fixed while permuting W ingestion. |

### Common controls

Freeze both commits from the implementation baseline, actual #36 contract version, adapter revisions, Git object format, fixture seed, machine, clock and runtime versions. Run three arms on identical inputs in disposable repositories. First use existing Git snapshots and retained ref history. Then add a minimal append-only journal with explicit predecessors, inbox cuts and input IDs. Finally project those same events into WARP. Give both history arms the same causal metadata. Attribute any improvement from extra instrumentation to the instrumentation.

Compare against a hand-authored truth table independent of the three readers. Normalize only documented incidental differences such as temporary paths. Record durable field differences after each transition, missing support, false grants, unsafe refusals, duplicated effects, bytes before and after packing, cold recovery time, warm query time, bytes read and adapter effort. Report sample counts and raw measurements. For A, run one small trace and repeat cold recovery three times if budget permits. Defer scaling claims until larger seeded runs. Report incomplete measurements honestly.

### A · Mirror without influence

Allocate 30 minutes to freeze #36 inputs and expected answers, 60 to snapshot and journal replay, 90 to WARP ingestion and bounded reading, 45 to crash and duplicate injection, and 15 to findings. Two clones observe a free task. One wins authoritative admission, the other receives a refusal. Crash after the winning write before export. Disconnect, resume, duplicate the winning event and then eject. Compare mirror-off and mirror-on effects, including rejected attempts and each concert’s observed plan, revision, grant generation and review. Require identical authoritative outcomes and one grant. Stop if the actual contract lacks sufficient evidence. Keep #63 out of A.

### B · Projection parity and lifetime

Run East and West over overlapping scopes. At each source boundary compare normalized membership, claims, holds, discoveries and review subjects. Compare derived views using identical observations and clocks. Test an out-of-scope prerequisite, a train contraction cycle and an alternative resource holder. End East, prune disposable unpinned data, restore into a clean clone and open North. Require retained support or an explicit gap, no inherited grant and no loss of West’s history. Repeat after an unrelated writer advances.

### C · Independent writers

Publish test results, discoveries, review observations and capacity concurrently from four clones. Vary synchronization order, duplicate deliveries and drop one parent. Require equivalent normalized answers for equal source cuts, preserved incomparable events, gap reporting and no train or ownership changes. Include a same-ID/different-payload collision and a writer restart. A reconstructed ingestion chain must not imply source causation.

### D · Partition and reunion

Partition worker W1 at generation 7. Let the authority reassign to W2 at generation 8. W1 commits and tests locally within its allowed scope. Deliver its result both before and after the new grant reaches the mirror. Require rejection at authoritative publication in both orders, preserved local commits and an independent reuse verdict for the test result. Repeat with the authority unreachable and with a generation change between check and publish.

### E · Interrupted effects

Crash after intent, authority, revert, discovery and hold writes. Exercise both orders of the last two, stale CAS, changed worktree branch and lost provider acknowledgement. Restart offline, then reconnect and retry twice. Compare real ref histories, ticket identities and complete descendant sets with the expected operation. Require indeterminate during uncertainty, continued independent dispatch and exactly one logical effect after recovery. A duplicated revert or lost hold stops evaluation.

### F · Historical justification

Run the delayed-review incident with complete, incomplete and conflicting evidence. Move the rejection across the conductor’s visibility boundary without changing its provider timestamp. Reorder mirror ingestion. Replay original predicates and consumed inputs, then independently assess mandatory coverage. Require an unchanged historical answer when only later facts change, a changed retrospective answer, and an indeterminate result for an irrecoverable cut. Include a control with a valid fresh approval. Compare journal and WARP support paths side by side.

### G · Counterfactual scheduling

Use #63 only after F. Reproduce the recorded schedule first. Compare immediate departure against waiting for a fuller train with identical observations, capacity, deterministic ties and budget. Identify the first different action. Truncate the trace there and require an identical prefix result. Mark later costs measured, modeled or unknown. Assert zero writes to source refs, authority and observation stores and zero external actions.

### Findings and decision rule

For each run retain a sanitized trace, expected answers, actual answers by arm, exact reproduction command, revisions, fault point, timing samples, bytes, missing support, discrepancies and a recommendation. Record a specific question WARP answers better and the measured cost of doing so. A faster history reader with missing evidence fails.

- **Stop** if convergence can grant authority, the mirror changes live behavior, recovery depends on a best-effort dual write, future evidence leaks, or the simpler journal answers the same questions with less operational burden.
- **Continue one bounded spike** when a specific unresolved question has a discriminating next test. Record what result would reverse the recommendation.
- **Propose an optional adapter** only after reproducible added value, clean restoration, safe isolation and acceptable measured costs. Agree on production budgets before a rollout decision. Replacing operational storage requires a separate RFC.

Rollback is to stop the isolated exporter, retain the evidence packet and remove disposable stores. No live migration or ref repair is part of the experiment.

## GATOS and the replacement-conductor test

*Git As The Operating Surface™* suggests one practical acceptance test. Shut down every conductor, discard all caches and start a fresh process with access only to documented retained history and configured authorities. Ask it to name the outstanding obligations, show what each predecessor actually knew, identify which outcomes remain uncertain and explain the next safe step.

Run once without the authority service. It should still explain the past and preserve unfinished work. Restore the service and grant only part of the original scope. It should resume exactly the eligible subset. If restoring history alone restores permission, the design fails.

**Open decisions for the first findings report.** Can #36 preserve per-conductor receipt identity across cleanup so #38 can reference it? Can the pinned WARP public API reopen the exact bounded question after transfer? Which operator question remains expensive or unreliable in the journal arm? These answers determine whether the adapter earns its place.

[Replacement-conductor test #95](https://github.com/taskalisk/symphony/issues/95)
depends on [experiment F](https://github.com/taskalisk/symphony/issues/91)
which depends on E for interrupted operations. Run it against the journal
and any WARP adapter still under consideration.
A clean recovery must account for each obligation exactly once. Retain the
offline explanation, the restored grant set and the attempted action IDs
so a reviewer can check the eligible subset independently.

## Run the semantic oracle

Run `python3 -I -B docs/concert_oracle.py` from the repository root.
This adaptation of the supplied nine-case oracle checks a fixed candidate
and one rule requiring consumption of a fresh approval and no visible
rejection. It reports visibility and freshness separately. It assumes a
declared coverage flag and known event contents. It cannot establish real
source coverage, reopen a WARP coordinate or test the Symphony scheduler.
The pilot below transfers Git refs. Opening the same formal coordinate
through a public API in a clean process remains unproven.


## Reproduce the pilot

The input came from installed git-symphony 0.2.0 in a temporary repository
using the demo DAG and plan from [the Symphony harness](https://github.com/taskalisk/symphony/blob/fcbc7bc1fdb6c2c628d056a60c33dc2fc63ad601/test/lib/harness.sh).
With `SYMPHONY_NOW=2026-12-30T08:00:00Z` and repository-local locks, I
initialized c1, claimed the first task, committed a file, boarded the task
on train a and ejected its merge. Discovery D-001 parked the task at epoch
four. There were no claimed descendants. The listing freezes selected
fields from each `payload.json` in order from
oldest to newest (`git rev-list --reverse refs/symphony/concerts/c1/state`).
The OIDs are opaque fixture labels here. Running this listing only requires
git-warp and recreates the observation experiment, not the Symphony run.

In a disposable checkout of git-warp at
`858963eb9a52b91362c807c9b7c08863bd2dcb20` with dependencies installed
and a Git author configured, run the following inside its development
container. Set RFC to the path of this document inside the container.
The pilot used Node 22.24.0 with the network disabled.

```sh
sed -n '/^```javascript$/,/^```$/p' "${RFC:?Set RFC to the Markdown file}" |
  sed '1d;$d' | bash scripts/run-in-docker.sh node --input-type=module
```

The first attempt omitted the substrate marker and failed with
`E_SUBSTRATE_MARKER_MISSING`. The next expected an empty result for a
missing property. The completed read yielded a null value. The corrected
run ended with `cut OK` after observing three present and two absent values.
The reader already knows the five subject IDs. This does not test discovery
of unknown records or validation of arbitrary multi-writer cuts.

```javascript
import { execFileSync } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert/strict';
import {
  Warp,
  WarpAddress,
  GitStorage,
  WarpAccessPort,
  WarpReadGrant,
  WarpWriteGrant,
  RetainedWriteReceipt,
  ObserverIdentity,
  Optic,
  Purpose,
  ReadBudget,
} from './index.ts';
import { intent } from './advanced.ts';
const budget = { records: 1024, bytes: 1048576, work: 50000 };
class Access extends WarpAccessPort {
  async authorizeRead(r) {
    return new WarpReadGrant({
      authority: r.observer.toString(),
      budget: ReadBudget.of(budget),
    });
  }
  async authorizeWrite(r) {
    return new WarpWriteGrant({ authority: 'test:' + r.writer, budget });
  }
}
function git(cwd, ...args) {
  return execFileSync(
    'git',
    ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', ...args],
    { cwd: join(root, cwd), encoding: 'utf8' },
  ).trim();
}
const root = mkdtempSync(join(tmpdir(), 'concert-'));
const open = (dir) =>
  Warp.open(WarpAddress.of(rootStorage(dir), 'concert'), new Access());
function rootStorage(dir) {
  return GitStorage.at(join(root, dir));
}
async function emit(dir, writer, fact) {
  const w = await open(dir);
  try {
    const r = await w
      .as(writer)
      .execute(
        intent.entity.addAuto({ namespace: 'fact', properties: { body: fact } }),
      );
    assert(r instanceof RetainedWriteReceipt, r.constructor.name);
    return r.occurrences[0].subject;
  } finally {
    await w.close();
  }
}
async function read(dir, subjects) {
  const w = await open(dir),
    out = [];
  try {
    const q = Optic(w.forObserver(ObserverIdentity.of('person', 'audit'))).forPurpose(
      Purpose.of('concert', 'audit', 1),
    );
    for (const s of subjects) {
      const o = await q.node(s).prop('body').read();
      const v = [];
      for await (const entry of o) v.push(entry.value);
      const receipt = await o.receipt;
      assert.equal(receipt.status, 'completed');
      out.push(v);
    }
    return out;
  } finally {
    await w.close();
  }
}
const rows =
  `{"oid":"90ccf9844f8de5595ae8bc296143df4dcb7496dd","epoch":1,"merged_tasks":[],"parked_tasks":{},"branch":"train/c1/a"}
{"oid":"769e49c4f21caed951bf7396173ba41c179c8b9e","epoch":2,"merged_tasks":[],"parked_tasks":{},"branch":"train/c1/a"}
{"oid":"67341eccdfa7c862bc1394cec4bb729b54999729","epoch":3,"merged_tasks":["example/demo#1"],"parked_tasks":{},"branch":"train/c1/a"}
{"oid":"17ac8d3d79f4c4dcdd9b6f979edd94527b716fcb","epoch":4,"merged_tasks":[],"parked_tasks":{"example/demo#1":{"branch":"symphony/c1/example/demo/issue-1","issue":"example/demo#1","issue_num":1,"kind":"failed","parked_at":"2026-12-30T08:00:00Z","reason":"fixture","ticket_id":"D-001","worktree":null}},"branch":"train/c1/a"}`.split(
    '\n',
  );
for (const dir of ['a', 'b', 'cut']) git('.', 'init', '-q', dir);
const ids = [];
const ref = (w) => 'refs/warp/concert/writers/' + w;
function copy(dst, src, w, rev = ref(w)) {
  git(
    dst,
    'fetch',
    '--quiet',
    '--no-tags',
    '--no-prune',
    '../' + src,
    rev + ':' + ref(w),
    'refs/warp/concert/substrate-version:refs/warp/concert/substrate-version',
  );
}
for (const row of rows.slice(0, 3)) ids.push(await emit('a', 'conductor', row));
const pinned = git('a', 'rev-parse', ref('conductor'));
copy('b', 'a', 'conductor');
const [boarded] = await read('b', [ids[2]]);
assert.deepEqual(boarded, [rows[2]]);
const reject = 'reject:' + JSON.parse(boarded[0]).oid;
const rid = await emit('b', 'reviewer', reject);
const absent = await read('a', [rid]);
console.log('before', absent);
assert.deepEqual(absent, [[null]]);
ids.push(await emit('a', 'conductor', rows[3]));
assert.deepEqual(
  await read('a', ids),
  rows.map((x) => [x]),
);
console.log('roundtrip OK', ids.length);

copy('a', 'b', 'reviewer');
copy('b', 'a', 'conductor');
for (const d of ['a', 'b'])
  assert.deepEqual(
    await read(d, [...ids, rid]),
    [...rows, reject].map((x) => [x]),
  );
console.log('both writers visible');
copy('cut', 'a', 'conductor', pinned);
const result = await read('cut', [...ids, rid]);
console.log(
  'cut',
  result.map(([v]) => (v === null ? 'absent' : 'present')),
);
assert.deepEqual(result, [...rows.slice(0, 3).map((x) => [x]), [null], [null]]);
console.log('cut OK');
```

## Early comparison with synthetic receipts

Can the mirror receive a rejection before the decision and still reconstruct
a view that excludes the rejection? Both the append-only Git journal and
Git-WARP answered yes with the same receipt metadata. A deliberately
incorrect reader that included every mirrored observation reported a
rejection in a decision whose conductor had seen only an approval.

Each store received seven synthetic decision records between the third and
fourth facts, or at the end when the fourth was missing. The candidate (k)
and approval (a) came first. The other facts were a rejection (r) and a
fresh check (f). Each result pairs rejection visibility with fresh approval
use. A missing input or incomplete coverage gives an indeterminate result.

| Visibility V | Used U | Coverage | Both stores with r then f or f then r | Both stores with f missing |
| --- | --- | --- | --- | --- |
| ka | ka | Complete | No, no | No, no |
| kaf | kaf | Complete | No, yes | Indeterminate |
| kaf | ka | Complete | No, no | Indeterminate |
| kafr | ka | Complete | Yes, no | Indeterminate |
| kafr | kaf | Complete | Yes, yes | Indeterminate |
| ka | kaf | Complete | Indeterminate | Indeterminate |
| kaf | kaf | Incomplete | Indeterminate | Indeterminate |

These are 42 checks against expected answers across two stores and three
delivery schedules. Both stores use the same reducer, known IDs and trusted
fixture contents. The reducer checks a whole visibility manifest, so a gap
affects every decision citing that fact. There is no evidence here of a
storage advantage for WARP. This narrower test skips the snapshot arm,
real event feed, crash recovery, timing and size measurements. It leaves A
and F open.

Use the pilot's container setup and RFC variable. The following command
combines its helper functions with the comparison below.

```sh
{
  sed -n '/^```javascript$/,/^const rows =$/p' "$RFC" | sed '1d;$d'
  sed -n '/^```js$/,/^```$/p' "$RFC" | sed '1d;$d'
} | bash scripts/run-in-docker.sh node --input-type=module
```

```js
// Reuse the pilot's isolated access, read and write functions.
const { appendFileSync } = await import('node:fs');
const candidate = 'K';
const facts = {
  k: ['candidate', candidate],
  a: ['approval', candidate],
  f: ['checked', candidate],
  r: ['rejection', candidate],
};
const cases = [
  // V, U, coverage, expected rejection visibility and freshness use.
  ['ka', 'ka', true, [false, false]],
  ['kaf', 'kaf', true, [false, true]],
  ['kaf', 'ka', true, [false, false]],
  ['kafr', 'ka', true, [true, false]],
  ['kafr', 'kaf', true, [true, true]],
  ['ka', 'kaf', true, null],
  ['kaf', 'kaf', false, null],
];
function audit(events, ignoreVisibility = false) {
  const decisions = new Map();
  const seen = new Map();
  for (const [id, payload] of events) {
    if (id.startsWith('d')) decisions.set(id, payload);
    else seen.set(id, payload);
  }
  return cases.map((_, i) => {
    const [visible, used, complete] = decisions.get('d' + i);
    if (!complete || [...used].some(id => !visible.includes(id))) return null;
    const values = [...visible].map(id => seen.get(id));
    if (values.some(v => !v || v[1] !== candidate)) return null;
    // Negative control deliberately treats the entire mirror as visible.
    const reviews = ignoreVisibility ? [...seen.values()] : values;
    const rejected = reviews.some(([kind]) => kind === 'rejection');
    return [rejected, used.includes('a') && used.includes('f')];
  });
}
const expected = cases.map(row => row[3]);
for (const [i, order] of ['karf', 'kafr', 'kar'].entries()) {
  const dir = 'mirror' + i;
  const journal = 'journal' + i;
  for (const name of [dir, journal]) git('.', 'init', '-q', name);
  const records = [...order].map(id => [id, facts[id]]);
  records.splice(3, 0, ...cases.map((row, j) => ['d' + j, row.slice(0, 3)]));
  const subjects = [];
  for (const record of records) {
    const line = JSON.stringify(record);
    appendFileSync(join(root, journal, 'events'), line + '\n');
    git(journal, 'add', 'events');
    git(journal, 'commit', '-qm', record[0]);
    subjects.push(await emit(dir, 'mirror', line));
  }
  const fromGit = git(journal, 'show', 'HEAD:events').split('\n').map(s => JSON.parse(s));
  const fromWarp = (await read(dir, subjects)).map(v => {
    assert.equal(v.length, 1);
    return JSON.parse(v[0]);
  });
  for (const source of [fromGit, fromWarp]) {
    assert.deepEqual(source, records);
    const control = audit(source, true);
    assert.deepEqual(control[0], [true, false]);
    const result = audit(source);
    assert.deepEqual(result[0], [false, false]);
    console.log(order, 'ka rejection: control', control[0][0], 'bounded', result[0][0]);
    assert.deepEqual(result, order.includes('f') ? expected : [[false, false], null, null, null, null, null, null]);
    console.log(order, source === fromGit ? 'journal' : 'warp', JSON.stringify(result));
  }
}
```
