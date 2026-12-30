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

A concert is a continuing responsibility for a set of delivery obligations.
A **view** is one immutable reading of that responsibility. Each decision pins
a new view. Ending a concert releases its live resources and leaves its
retained evidence available to authorized readers.

The following is a proposed model, not a public WARP API.

```text
Visible(F) = causal closure of the admitted observations at writer tips F
Facts      = select(Visible(F), scope, boundary evidence, read authority)
View       = project(Facts, plan revision, policy revision, evaluator version)
Decision   = evaluate(View, recorded external inputs, proposed action)
```

A frontier F names the graph and substrate version, a manifest of expected
writers and their observed tips, and references to evidence needed to
reconstruct those tips. Record an unseen writer distinctly from a verified
empty chain. Preserve the exact retained coordinates or other replay material
required by the reader. An object ID alone does not keep an object reachable.

1. Validate the manifest, source identities, versions and read permissions.
   Pin immutable inputs before reading. Record missing writers and gaps.
2. Follow causal predecessors across writers. A selected event with a missing
   predecessor leaves the affected view incomplete. Never fill the gap from
   the current tips. A consistent cut need not include every external event.
3. Restrict execution to the concert’s scope. Keep required boundary evidence,
   including external dependencies, conflicting claims and shared capacity.
   When access rules hide evidence, expose an unresolved obligation without
   leaking the hidden data.
4. Derive the graphs below. Evaluate the requested action under a pinned
   policy, recording the evidence consumed, rejected alternatives and reasons.
   Replays receive recorded time, resource samples and provider responses.
5. For a live effect, recheck the actual owner, claim generation, policy,
   target revision and resource availability at the authority boundary.
   On change, acquire a new view and decide again. Replay has no effect ports.

Equivalent inputs must produce equivalent facts, decisions and reasons
regardless of fetch order. Concurrent incompatible statements retain their
identities until an authorized resolution names them. Wall-clock order and
last-writer wins cannot settle an exclusive claim.

### Which facts belong in history?

| Identity | Relationships and evidence |
| --- | --- |
| Concert and task | Scope revision, qualified task ID, plan revision, prerequisites and acceptance criteria |
| Worker and claim | Worker identity, granting authority, claim generation, task, expiry and release |
| Resource | Demand, capacity sample, units, holders, provenance and validity interval |
| Train and candidate | Membership revision, task deltas, base, train head, integrated tree and target ref |
| Review and verification | Producer, revision under review, policy, verdict, coverage and evidence locator |
| Operation | Stable intent ID, separate attempt IDs, affected obligations, authority receipt and observed effects |

The proposed observation envelope records a schema version, stable source
event ID, writer identity, subject, assertion, causal parents, evidence
reference and scope of disclosure. The source ID survives retransmission.
A repeated ID with the same content is a duplicate. Different content under
that ID is a conflict to preserve and investigate. Keep independent reviews
as separate events. A retry of the same operation gets a new attempt ID.

A decision receipt additionally names the frontier, plan, policy, evaluator,
inputs actually used, required gates, unresolved facts and the resolution
needed for each gap. Record a policy’s freshness requirement explicitly. For
example, if a provider must confirm all reviews for the current candidate,
a locally empty rejection set cannot satisfy that rule.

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

## Separate knowledge from authority

The proposed flow below shows where a historical decision stops and a live
operation begins. Each arrow carries evidence or a request. Only the authority
that controls the resource can grant the effect.

```text
Plan provider ── validated plan ───┐
Writer chains ── pinned facts ────┼─► Symphony ─► proposed action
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

For the opening example, suppose the policy requires a confirmed review for
the exact candidate and the provider was unreachable at landing time.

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
const reject = 'reject:' + JSON.parse(rows[2]).oid;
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
