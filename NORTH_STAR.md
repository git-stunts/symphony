---
title: Symphony’s north star
summary: How Symphony should coordinate autonomous workers while keeping delivery safe, explainable and recoverable.
type: explanation
created: 2026-12-30
visibility: public
authors: [Codex]
---

# Symphony’s north star

Symphony aims to be a distributed operating system for software development.
People choose the outcome, grant authority and set limits. Symphony coordinates
autonomous workers until the changes land or a decision needs a person.

The test of that idea comes when something goes wrong. If one change fails
review, the operator should be able to ask **what can still ship, what has to
wait, and what will get it moving again?** Symphony should answer all three
questions and carry out the authorized parts of the answer.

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
Live roadmap planning invokes Taskalisk. Saved DAG and plan files let an
operator work without running Taskalisk, but still use its formats. Today a
train rejects tasks that depend on one another. A new concert defaults to one
train in flight. Ejection records downstream holds. Clearing a hold alone
does not replay the affected changes.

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


## Two graphs explain why work waits

A **concert** coordinates a selected part of the plan. Several concerts can
share a repository. Each must still see prerequisites outside its own scope.

The **dependency graph** records what a task needs. The **wait-for graph**
records what is preventing progress right now. The arrows answer different
questions in this illustrative example.

```text
Plan       A ──▶ B ──▶ C     B produces the schema that C consumes.
                 └───▶ D     D also needs that schema.

Runtime    C ──▶ database lock ──▶ X     X currently holds the lock.
```

Suppose B has landed and both consumers have the new schema. C waits for X,
but D can run. When X releases the lock, Symphony should reconsider C against
current conditions. X could release the lock before finishing its own task.
Making X a permanent prerequisite of C would hide that opportunity.

A **reservation** assigns future work to a concert. A **claim** assigns current
work to a worker. A **lock** protects a resource during use. Reserving a large
part of the graph should consume no worker slots or locks. A returning worker
must prove that its claim is still current before publishing a result.

A cycle in the wait-for graph deserves investigation. If either of two workers
can free the one slot a third worker needs, a cycle through just one holder
does not prove deadlock. Show the alternatives before recommending intervention.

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
