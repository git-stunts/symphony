---
title: Symphony’s north star
summary: How Symphony should coordinate autonomous workers while keeping delivery safe, explainable and recoverable.
type: explanation
created: 2026-12-30
visibility: public
authors: [Codex]
---

# Symphony’s north star

> **People decide what should happen. Symphony determines what can safely happen next, makes it happen, and remembers enough to recover when it goes wrong.**

Symphony aims to be a distributed operating system for software development.
Within the authority and limits people grant, it coordinates autonomous
workers until the changes land or a decision needs a person.

The test of that idea comes when something goes wrong. If one change fails
review, the operator should be able to ask **what can still ship, what has to
wait, and what will get it moving again?** Symphony should answer all three
questions and carry out the authorized parts of the answer.

**The delivery obligations survive.** A worker can disappear, a train can
split and a planner can change. Symphony must still account for the work,
its prerequisites, its acceptance criteria and the evidence needed to land it.

## Where planning ends and execution begins

| System | Question | Example answer |
| --- | --- | --- |
| Taskalisk | Given the declared dependencies and constraints, which tasks are ready and which could run together? | Both migrations have their prerequisites. They need the same exclusive resource, so choose one. |
| Symphony | Given the plan, current owners, capacity and delivery evidence, what can safely happen next? | The first migration holds the database lock. Run the independent documentation task now. Reconsider the second migration when the lock is released. |

Taskalisk is the default planner. The scheduler should require a **validated work
plan**. Any provider that can meet that contract should be usable. A second
provider earns support by passing the same admission tests as Taskalisk.

The plan must identify its source and revision, the scope of work, stable task
identities, prerequisites, evidence of completion, dispatch restrictions and
resource demands. An explicit empty set of constraints is meaningful. Missing
information is grounds to pause affected work. Importing a plan grants no
authority to execute commands or merge changes.

## What ships today

The [current command reference](README.md#commands) describes the supported CLI.
Existing consumers can keep their scripts and saved concerts. This guide
changes no commands, output formats or runtime behavior.
Live roadmap planning invokes Taskalisk. Saved DAG and plan files let an
operator work without running Taskalisk, but still use its formats.
`merge-to-train` checks the dependency boundary when boarding a task.
`init --adopt-train --boarded` records the supplied membership without
checking dependencies between those members. Inspect that layout before
adoption. A new concert starts with one active train and none in flight.
The default limit is one train in flight. Ejection records downstream holds.
Clearing a hold alone does not replay the affected changes.

The rest of this document describes the intended design. Consult the
[current admission and release rules](README.md#admission-and-safety-invariants)
before operating a concert.

## What should survive a restart?

Keep durable coordination state in Git. A ref names the current snapshot.
The commit it points to contains a `payload.json` file. For example, the
existing `refs/symphony/concerts/<id>/state` history lets an operator inspect
how train membership changed without adding files to the product branch.
Separate refs hold the plan and discoveries. See the
[storage model](README.md#architecture) for the current layout.

Preserve decisions that a restart cannot safely reconstruct, including
ownership, verified revisions, review evidence and unfinished operations.
Recompute readiness, rankings and temporary waits from fresh observations.
A saved report that a lock was free yesterday cannot grant it today.

Require writers to name the revision they expect to replace. If another
writer wins, reread and reconsider the action. Worktrees in one repository
share refs. Separate clones need explicit coordination through an agreed
remote. Updating a Git ref cannot make an external action atomic, so recovery
must also check what happened outside Git.

### Can history outlive a concert?

Consider a review that rejects a candidate before it lands. The rejection
reaches the conductor after the merge. An audit needs four separate answers.

| Question | Evidence to preserve |
| --- | --- |
| What had happened? | The reviewer's verdict and the candidate it addressed |
| What had the conductor observed? | The versions it had received at decision time |
| What did the conductor use? | The inputs recorded with the decision |
| What was required? | The applicable policy, authority and evidence of satisfied gates |

If policy required a fresh review check, a missing rejection in the local
view cannot establish approval. Later evidence can change our understanding
of the merge without changing what the conductor knew then.

One design worth testing is a concert as a **causally bounded projection**
of shared history. Its scope selects relevant tasks. Its causal frontier
identifies the observations available for that decision, including their
causal predecessors. Its policy determines which observations apply. Two
concerts could share evidence and reach different decisions. Ending one
concert would leave its history available to the next. A new concert could
reuse an old test result if its inputs and policy still match. It would
need its own authority to act.

An operator looking at that history should be able to switch among four
questions without confusing the answers.

| View | Question |
| --- | --- |
| Live | What can we safely do now? |
| Historical | What could we justify with the evidence we had then? |
| Retrospective | What does later evidence tell us about that decision? |
| Counterfactual | Given only what we knew then, what might a different policy have changed? |

The [Git-WARP experiment](https://github.com/taskalisk/symphony/issues/75)
should first mirror observations without changing execution. Disconnected
workers could record discoveries, test local changes and continue work
within existing grants. Two workers could also observe the same task as
free. Combining their histories later cannot prevent a double claim.
Exclusive work requires a current grant from the shared authority. Check
its generation again before accepting a result. If authority cannot be
confirmed, preserve the local work and defer publication.


## Three graphs answer different questions

A **concert** coordinates a selected part of the plan. Several concerts can
share a repository. Each must still see prerequisites outside its own scope.

| Graph | What does an edge mean? | What must Symphony check? |
| --- | --- | --- |
| Dependency | A prerequisite precedes its consumer. | Every required input is accounted for and the task plan is acyclic. |
| Train | One atomic landing must precede another. | Grouping tasks preserves a feasible landing order. |
| Wait-for | An action currently needs a resource, decision or observation. | The recorded conditions still explain the wait, including alternative ways to proceed. |

Two concerts run concurrently in the same repository. East coordinates
the schema change A and B on one train. West coordinates its consumers
C and D on another. West keeps B in its plan as an external prerequisite.
An East worker, X, also holds the shared database lock for a separate
validation task that can continue after B lands.

```text
Plan       A ──▶ B ──▶ C     B produces the schema that C consumes.
                 └───▶ D     D also needs that schema.

Trains     [ A B ] ──▶ [ C D ]          One outstanding landing dependency.

Runtime    C ──▶ database lock ──▶ X     X currently holds the lock.
```

Once East lands A and B together, West verifies the schema on its own
base. C needs the database, so West runs D while X continues validation.
When X releases the lock, West rechecks C's inputs and tries to acquire
the lock. X could release the lock before finishing its own task.
Making X a permanent prerequisite of C would hide that opportunity.

A **reservation** assigns future work to a concert. A **claim** assigns current
work to a worker. A **lock** protects a resource during use. Reserving a large
part of the graph should consume no worker slots or locks. A returning worker
must prove that its claim is still current before publishing a result.

A cycle in the wait-for graph deserves investigation. If either of two workers
can free the one slot a third worker needs, a cycle through just one holder
does not prove deadlock. Show the alternatives before recommending intervention.
Account for conditions that must all hold, any one of several compatible
workers, a minimum number of slots, lease expiry, human decisions and evidence
for a specific revision. A deadlock diagnosis must explain why no permitted
sequence of transitions can restore progress under the stated assumptions.

## The DAG defines correctness. Train boundaries are an optimization.

A **train** is a group of changes proposed for one atomic landing. The scheduler
should be able to board work, split a train, consolidate compatible trains or
park work for later. Every prerequisite must already be present on the target
branch or land in the same atomic change.

Consider the same four tasks. These illustrative layouts preserve the same
dependencies. Each arrow below means the train on the left must land first.

```text
One landing       [ A B C D ]
Two landings      [ A B ] ──▶ [ C D ]
Three landings    [ A ] ──▶ [ B ] ──▶ [ C D ]
```

**Every proposed train partition must induce an acyclic graph of outstanding
inter-train prerequisites.** Check this after boarding, splitting, consolidation,
ejection, repair and reassignment, before publishing the new layout.

To see why, put A and C on the first train and B and D on the second.
Replace each task with its train and keep the dependencies that cross train
boundaries. This graph contraction turns an acyclic task plan into a cycle.

```text
Train 1 [ A C ] ──▶ Train 2 [ B D ]     A must precede B.
Train 2 [ B D ] ──▶ Train 1 [ A C ]     B must precede C.
```

Neither train can land first. Reject the layout and show both task edges.
Moving C to the second train would restore a valid order.

If B fails review, A can still land. Park B for repair and preserve C and D
with their original changes, bases and reasons for waiting. When the repair
passes verification, replay C and D independently against it. If only C fails,
A, B and D can still land together after the new combination passes its gates.

Splitting also makes sense on a healthy train. Landing A early might unblock
another concert. Keeping all four together might save a review cycle. A
scheduling policy can compare those costs without changing the landing rule.

## How the conductor should decide

1. **Observe.** Reconcile the plan with claims, resource use, Git refs and
   review evidence. A notification is a reason to look again. Recheck the
   facts before acting.
2. **Admit.** Apply authority, dependencies, holds and capacity limits. Explain
   each refusal with its blocker and the event that could change the decision.
3. **Choose.** Let a replaceable policy rank the admissible options. Keep
   concurrency within actual resource budgets. Count speculative work against
   those budgets and preserve the upstream revision each worker used.
4. **Verify.** Test the integrated change. If another train advances the base
   while review is underway, check the new merge candidate. A green task
   branch alone cannot prove the combined tree works.
5. **Recover.** Record intent and observed effects so a restart can distinguish
   a pending action from one that already succeeded. After a crash between a
   Git merge and a state update, inspect Git before attempting another merge.

Keep these decisions in a deterministic core. Application code should request
only the capabilities it needs. Adapters translate Git, planner, clock and
review-provider observations into typed facts. Run the same workflows against
controlled substitutes to reproduce failures and compare scheduling policies.

## When the outcome is unknown

Suppose GitHub accepts a merge, the connection drops and the conductor
crashes. On restart, GitHub is unreachable. What can Symphony safely report?

| Outcome | What the evidence establishes |
| --- | --- |
| Pending | The operation is queued or known to be in progress. |
| Succeeded | The intended effect occurred. |
| Failed | The attempt failed with a known result. |
| Indeterminate | The effect may have occurred and the available evidence cannot settle it. |

The merge is **indeterminate**. Preserve the request identity and candidate
revision. Hold any retry that could duplicate the effect and any action that
depends on its outcome. Continue independent work. Tell the operator what
would resolve the uncertainty, such as a matching merge record and evidence
that the target branch contains the delivered change.

## When progress is guaranteed

If the conductor keeps running and an authorized action stays eligible with
its resources available, fair scheduling guarantees it eventually gets a
turn. A stream of higher-priority arrivals must not starve it. This promises
an attempt. Completion still depends on workers, reviewers
and external services responding. A review that never arrives calls for a
visible wait with an owner and a next step.

## What belongs in Symphony?

Symphony should own coordination. Project maintainers decide what counts as
acceptable work. Planners describe dependencies. Reviewers supply judgments.
Repository protections remain authoritative. When evidence is incomplete,
preserve the work and identify the decision that needs attention.

Judge a scheduling change by whether it delivers verified work sooner within
the same constraints. Compare time to unblock downstream tasks, time spent
waiting and work discarded after failures. A higher worker count alone proves
little. A policy that keeps every worker busy by repeatedly rebuilding the
same invalid stack has made delivery worse.

For a proposed feature, ask which decision it improves, what evidence makes
that decision safe, and how an interrupted operator can resume it. Track the
implementation in the [Symphony backlog](https://github.com/taskalisk/symphony/issues).
