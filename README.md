---
title: git-symphony
summary: Reference and quick-start guide for running git-locks-guarded rolling-frontier merge trains over Taskalisk issue-dag/2 DAGs.
type: reference
created: 2026-12-28T00:00:00-08:00
updated: 2026-12-29T23:10:00-08:00
visibility: public
authors:
  - James Ross
  - Antigravity
---

# git-symphony

`git-symphony` orchestrates rolling-frontier merge trains over Taskalisk `issue-dag/2` DAGs using commit-backed Git refs guarded by [`git-locks`](https://github.com/git-stunts/locks). Multiple parallel workers claim unlocked frontier tasks, board verified branches onto a wave-bounded train with hard size caps, and require commit-SHA-bound review attestations and ancestry checks before landing trains onto `main`.

## Prerequisites

Install the tools in Table 1 before building or running `git-symphony` on a repository. Missing required runtime tools fail closed with exit status `2`. Optional event sources report gaps as described below.

| Tool | Requirement | Notes |
| --- | --- | --- |
| Git | `>= 2.31` | Used for worktree management, ancestry checks, and atomic `git update-ref` compare-and-swap (CAS) mutations. |
| [`git-locks`](https://github.com/git-stunts/locks) | Required on `PATH` for lock-protected mutations | Serializes these operations via `GIT_LOCKS_STORE=self`. Local `events` needs only Git and updates consumer receipts with Git CAS. |
| `taskalisk` | Required for `--roadmap` | Compiles live GitHub issues into `dag.json`; optional when passing `--dag-file` with `--plan-file`. |
| `gh` (GitHub CLI) | Required for `check-gate --pr` | Queries live PR CI status, review threads, and review decisions via `gh api graphql`; optional when passing `--pr-gate-json <file>` or running local-only gates. |
| Rust toolchain | Pinned in [`rust-toolchain.toml`](rust-toolchain.toml) | Required at build time for `make install` and `make install-bin` (`cargo build --release --offline --locked --bin git-symphony`). |
| `sync-agents` | Optional for `make install`; required for `make install-skill` | Copies [`skills/symphony/`](skills/symphony/) into your canonical agent hub without symlinking this checkout. When absent, `make install` warns and skips the skill step, while `make install-skill` fails closed. |

_Table 1. Runtime and build prerequisites for `git-symphony`. Missing required tools fail closed with exit `2` before mutating refs or worktrees._

Once these tools are available on `PATH`, compile and install the Rust binary locally.

## Install

`git-symphony` ships as a compiled Rust binary built from this workspace. Run the runnable commands in Listing 1 from the repository root to build the release binary (`cargo build --release --offline --locked --bin git-symphony`), copy `git-symphony` and create its relative `symphony` symlink inside `~/.local/bin`, install the companion agent skill when `sync-agents` is on `PATH`, and verify Git subcommand discovery. Pass `PREFIX=/your/prefix` to target a different install directory.

```bash
make install
export PATH="$HOME/.local/bin:$PATH"
git symphony --version
```

_Listing 1. Runnable local Rust binary installation and version check. Running `git symphony --version` confirms that Git discovers `git-symphony` on `PATH`._

Neither the installed binary nor the installed skill symlinks back to this repository checkout, so local edits and rebuilds do not change the installed version until you reinstall. Verify that `git symphony --version` exits `0` before initializing a concert, and run `make uninstall` (with the matching `PREFIX` if customized) to remove the installed binary and symlink.

### Install targets and agent skill

Install the companion skill at [`skills/symphony/SKILL.md`](skills/symphony/SKILL.md) so AI agents follow the separated Worker, Train Conductor, and DAG Dispatcher protocols, including mandatory Baker Street review attestation, release-gate verification, and anti-weakening rules. Choose the Make target in Table 2 based on whether you manage agent skills with `sync-agents`.

| Target | Installs | Behaviour when `sync-agents` is missing |
| --- | --- | --- |
| `make install` | Release binary (`$(PREFIX)/bin/git-symphony`, relative symlink `symphony -> git-symphony`) and companion skill | Prints a warning to stderr, skips the skill step, and exits `0` after installing the binary. |
| `make install-bin` | Release binary and relative `symphony -> git-symphony` symlink only | Does not require or check `sync-agents`. |
| `make install-skill` | Copies `$(CURDIR)/skills/symphony` into the canonical agent hub via `sync-agents --force-skill --skill "$(CURDIR)/skills/symphony"` | Prints an error to stderr and exits nonzero (recipe exit `1`, `make` exit `2`). |

_Table 2. Make install targets defined in [`Makefile`](Makefile). Both `install-bin` and `install-skill` copy artifacts out of the checkout so development and installed versions stay separate._

If you do not use `sync-agents`, copy [`skills/symphony/SKILL.md`](skills/symphony/SKILL.md) into your agent skills directory manually rather than symlinking to this repository checkout. If an earlier install created a symlink to the checkout, remove that symlink before copying so `cp` does not fail on identical source and destination files.

## Architecture

The [concert projection RFC](docs/concert-projections.md) proposes a read-only experiment in reconstructing the evidence behind a scheduling decision.

`git-symphony` separates execution, release, and graph control across three independent planes backed by Git refs under `refs/symphony/*`, as shown in Figure 1.

```mermaid
flowchart LR
    W["Workers (Execution)"] -->|"claim-next / merge-to-train / park"| L["git-locks (GIT_LOCKS_STORE=self)"]
    C["Train Conductor (Release)"] -->|"flip-train / record-review / mark-landed / eject / reconcile"| L
    D["DAG Dispatcher (Control)"] -->|"discoveries / refresh-dag / unpark"| L
    L -->|"atomic CAS git update-ref"| CL["refs/symphony/claims/<owner>/<repo>/<N>"]
    L -->|"atomic CAS git update-ref"| CS["refs/symphony/concerts/<id>/{dag,state,discoveries}"]
```

_Figure 1. Plane separation and ref storage in `git-symphony`. All mutating subcommands serialize through `git-locks` and commit-backed CAS updates, while read-only gates such as `check-gate`, `status`, and `frontier` inspect the refs without taking write locks._

Table 3 maps each storage layer to the concurrency and audit invariant it enforces.

| Layer | Ref or branch pattern | Invariant enforced |
| --- | --- | --- |
| Repo-wide qualified claims | `refs/symphony/claims/q/<enc_owner>/<enc_repo>/<issue_num>` (with upgrade support for legacy `refs/symphony/claims/<issue_num>`) and shared remote `refs/symphony/admission` | Prevents concurrent concerts and separate clones from double-claiming a qualified issue or violating shared holds/meters across issues; repository names are Git-ref-safe encoded (`_` → `_5f`, `.` → `_2e`) and kept outside the legacy numeric namespace. |
| Concert state | `refs/symphony/concerts/<concert_id>/{dag,state,discoveries}` | Isolates independent concerts and persists `execution_repo`, `sem_capacities`, `train_limits`, `verify_cmd`, `review_policy`, `train_reviews`, `ejection_holds`, and Taskalisk admission metadata across `resume` and `sync`. |
| Concert branches and worktrees | `train/<concert_id>/<slug>`, `symphony/<concert_id>/<owner>/<repo>/issue-<num>`, `<wt>/<concert_id>/<owner>--<repo>--issue-<num>` | Keeps train and task branches and worktrees collision-free across concurrent concerts and multi-repository DAGs. |
| Audit trail | Commit-backed `payload.json` blobs | Preserves `git log` history for every state transition and review attestation and transports cleanly with standard `git push` and `git fetch`. |

_Table 3. Git ref and branch isolation guarantees. Qualified claim keys, execution scope enforcement, persisted train policies, and stored resource reservations keep concurrent workers isolated without external databases._

Keeping all coordination state in Git refs avoids external databases and allows full recovery after restarts.

### Admission and safety invariants

Ten admission, boarding, and release invariants govern every concert lifecycle transition so workers never execute foreign tasks, violate Taskalisk resource limits, mix dependent waves onto one train, exceed diff or issue caps, board unverified commits, stack unbounded unlanded trains, record no-op merges, revert the wrong task, or mark unreviewed or unmerged trains landed.

| Invariant | Enforcement rule | Required inputs |
| --- | --- | --- |
| Single-repository execution scope | `init` and `refresh-dag` bind the concert to one `execution_repo` (from `--repo`, `dag.source.repository`, or a single inferred repository); foreign-repository nodes remain valid graph prerequisites but never enter the local claimable frontier, and multi-repo DAGs with no declared scope fail closed. Ambiguous bare numeric `--issue` selectors fail closed before mutation; pass `owner/repo#N`. | `--repo <owner/repo>` when a saved DAG spans multiple repositories without `source.repository`. |
| Taskalisk dispatch holds and resource admission | Live `init` and `refresh-dag` ingest `taskalisk.frontier_node`, `taskalisk.node`, `taskalisk.batch`, and `taskalisk.lifecycle_finding` from `taskalisk plan` NDJSON; `claim-next` withholds tasks with `status: blocked` or `withhold_dispatch: true`, enforces exact and subtree-prefix `.holds` conflicts (global for `host/*`, repo-local otherwise) and `.meters` capacities (defaulting unknown semaphores to `1`), and re-evaluates dynamically whenever claims are released. | Automatic on live `--roadmap`; for saved `--dag-file`, pass `--plan-file <plan.jsonl\|receipt.jsonl>` (and repeatable `--sem-capacity <name>=<n>`), or explicitly opt out with `--allow-unadmitted-dag`. |
| Anti-chain wave-boundary boarding | Each train holds a single anti-chain wave: `merge-to-train` refuses with exit `1` (`reason: "wave_boundary"`, `train_ready_to_depart: true`, `claim_preserved: true`, and `blocking_boarded_issues` in JSON output) whenever any direct or transitive prerequisite is already boarded on `active_train`, preserving the claim, branch, and worktree. | Run `git symphony flip-train --concert <id>` to depart the current wave and open the next stacked train, then retry `merge-to-train`. |
| Hard train boarding caps | `init` persists hard boarding limits in `state.train_limits` (`--train-max-issues <n>`, default `5`; optional `--train-max-files <n>` and `--train-max-lines <n>` measured cumulatively relative to `active_train.base_ref`). `merge-to-train` refuses with exit `1` before mutating the train when boarding would exceed any cap, preserving the claim, branch, and worktree; `--train-max <n>` (or `SYMPHONY_TRAIN_MAX`) may only tighten, never bypass, `train_limits.max_issues`. | Configure caps at `init` with `--train-max-issues`, `--train-max-files`, and `--train-max-lines`; run `flip-train` once a cap is reached (`train_ready_to_depart: true`). |
| Pre-boarding verification gate | When `init --verify-cmd <cmd>` is configured, `merge-to-train` runs `bash -c <cmd>` inside the clean task worktree outside `git-locks` (setting `SYMPHONY_CONCERT_ID`, `SYMPHONY_ISSUE`, `SYMPHONY_BRANCH`, `SYMPHONY_TASK_TIP_SHA`, and `SYMPHONY_TASK_WORKTREE`), requires the worktree to stay clean after running, and re-verifies the branch tip SHA and worktree cleanliness under `git-locks` to defeat TOCTOU drift. Any failure exits `1` without mutating the train or dropping the claim. | Pass `--verify-cmd <cmd>` at `init` and keep the task worktree clean before boarding. |
| In-flight train backpressure and departure guards | `flip-train` refuses with exit `1` when the active train has zero boarded issues, carries active `ejection_holds` on any boarded issue, or when `in_flight_trains` has reached `train_limits.max_in_flight_trains` (default `1`). | Board at least one issue, clear any active ejection holds via `reconcile`, and land an in-flight train (or configure `--max-in-flight-trains <n>` at `init`) before flipping. |
| Commit-SHA-bound review gate and ancestry-verified landing | `record-review` appends a commit-SHA-bound verdict (`READY`, `CHANGES_REQUIRED`, `INVESTIGATION_REQUIRED`, or `BLOCKED`) only when `--sha` matches the live train branch HEAD; any subsequent commit invalidates prior attestations. `check-gate` evaluates all release gates deterministically (non-empty train, zero ejection holds, current `READY` reviews for the concert's persisted `review_policy` plus any additional `--require-reviewer` flags, and optional PR CI/thread/decision/admin-bypass checks). `mark-landed` verifies Git commit ancestry of every non-ejected boarded merge against `--base-ref` (defaulting to `base_branch` or its remote ref) and enforces `state.review_policy` (defaulting fail-closed to `baker-street`). | Record fresh reviews with `record-review`, verify with `check-gate`, and run `mark-landed` after merging to the base branch; customize required reviewers at `init` with repeatable `--require-review <reviewer>` or opt out only at `init` via `--no-review-gate`. |
| Ejection holds and transitive satisfaction | `eject` records durable `ejection_holds` for all impacted merged and concert-owned claimed descendants, blocking downstream unlocks through stale boarded intermediates and refusing `merge-to-train` on held claims while preserving their branch and worktree across `resume`. | Once prerequisites are restored, run `git symphony reconcile --concert <id> --issue <owner/repo#N>` for impacted merged tasks that remained on the train; if a task was itself ejected via `git revert -m 1`, explicitly restore its reverted patch (for example by reverting the eject revert commit or reapplying commits on a fresh branch) and verify the files before re-boarding. |
| Non-empty boarding verification | `merge-to-train` refuses no-op merges (equal tips or task branches that are already ancestors of the train tip) before invoking `git merge`, preserving the train, refs, claim, branch, and any uncommitted edits in the task worktree; after merging, it verifies the new commit has exact parents `(prior train HEAD, task branch tip)`. | Commit real changes on the claimed task branch before calling `merge-to-train`. |
| Verified ejection identity | Under the concert lock and before running `git revert -m 1`, `eject` resolves `--merge-sha` to a full commit ID and verifies that `(concert, train, canonical issue, merge commit)` identify exactly one current boarding entry with a recorded `merge_sha` on that train, rejecting swapped task/SHA pairs, inherited merges from other trains, stale SHAs after reboarding, duplicate ejects, and adopted entries without a recorded `merge_sha`. | Supply the exact `--train` slug, `--issue`, and recorded `--merge-sha` from `train_issues[slug]`; when adopting a pre-boarded train that may need coordinated ejection, pass `--boarded "<issue>=<merge_sha>"`. |

_Table 4. Admission, boarding, and release safety invariants enforced by `git-symphony`. Missing admission evidence, wave collisions, exceeded caps, failed verification, stale reviews, or ambiguous selectors fail closed before mutating branches or state._

Pass `--plan-file` alongside `--dag-file` whenever initializing from saved Taskalisk artifacts because `taskalisk.dag` (`dag.json`) alone omits `.holds`, `.meters`, and `taskalisk.lifecycle_finding` dispatch holds.

## Quick start

Run the illustrative sequence in Listing 2 inside a Git repository with a compiled Taskalisk `dag.json` and its matching `plan.jsonl` (or Parley receipt `.jsonl`). Set `DAG_FILE`, `PLAN_FILE`, and `WT_DIR` before executing.

```bash
CONCERT_ID="example-concert"
DAG_FILE="${DAG_FILE:?set DAG_FILE to a compiled dag.json path}"
PLAN_FILE="${PLAN_FILE:?set PLAN_FILE to the matching taskalisk plan NDJSON or receipt path}"
WT_DIR="${WT_DIR:?set WT_DIR to a writable worktree parent directory}"

git symphony init --concert "$CONCERT_ID" --dag-file "$DAG_FILE" --plan-file "$PLAN_FILE" \
  --worktrees "$WT_DIR" --train-max-issues 5 --train-max-files 40 --train-max-lines 1500 \
  --max-in-flight-trains 1 --verify-cmd "make lint" --require-review baker-street
git symphony frontier --concert "$CONCERT_ID"
git symphony claim-next --concert "$CONCERT_ID" --holder worker-1 --json
```

_Listing 2. Illustrative concert initialization and task claim with train size caps, in-flight backpressure, pre-boarding verification, and review policy. Passing `--plan-file` supplies `.holds`, `.meters`, and dispatch-hold admission metadata verified against `dag.json`'s `artifact_hash`._

After committing verified work inside the returned task worktree, board the branch onto the active train, flip the departing train, record a fresh commit-SHA-bound Baker Street review, verify the release gate, merge the PR to `main`, and record landing as shown in the illustrative commands in Listing 3.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_ID="${ISSUE_ID:?set ISSUE_ID to owner/repo#N}"
TASK_BRANCH="${TASK_BRANCH:?set TASK_BRANCH to the branch returned by claim-next}"
PR_NUM="${PR_NUM:?set PR_NUM to the departing train pull request number}"
EVIDENCE_REF="${EVIDENCE_REF:?set EVIDENCE_REF to the Baker Street review receipt or URL}"

git symphony merge-to-train --concert "$CONCERT_ID" --issue "$ISSUE_ID" --branch "$TASK_BRANCH" --json
git symphony flip-train --concert "$CONCERT_ID" --json
TRAIN_HEAD_SHA="$(git rev-parse "refs/heads/train/${CONCERT_ID}/a")"
git symphony record-review --concert "$CONCERT_ID" --train a --reviewer baker-street \
  --verdict READY --sha "$TRAIN_HEAD_SHA" --evidence "$EVIDENCE_REF" --json
git symphony check-gate --concert "$CONCERT_ID" --train a --pr "$PR_NUM" --json
git fetch origin main
git symphony mark-landed --concert "$CONCERT_ID" --train a --base-ref origin/main --json
git symphony status --concert "$CONCERT_ID" --json
```

_Listing 3. Illustrative boarding, stacking, review attestation, release-gate verification, and ancestry-verified landing sequence. Run `git symphony mark-landed` only after the departing train PR has merged into `origin/main`._

Run `git symphony status --concert "$CONCERT_ID" --json` after each transition to inspect active and in-flight trains, `train_limits`, `review_policy`, `train_reviews`, claims, ejection holds, withheld tasks, and open discoveries.

### Adopt an in-progress train branch

Start a concert on top of an existing train branch without resetting it by passing `--adopt-train` and `--boarded`, as shown in the illustrative command in Listing 4.

```bash
DAG_FILE="${DAG_FILE:?set DAG_FILE to a compiled dag.json path}"
PLAN_FILE="${PLAN_FILE:?set PLAN_FILE to the matching taskalisk plan NDJSON or receipt path}"

git symphony init --concert example-adopt --dag-file "$DAG_FILE" --plan-file "$PLAN_FILE" \
  --adopt-train train/b --boarded 39,40,41,42,43,44,51,52,53 --json
```

_Listing 4. Illustrative adoption of an existing train branch. `init` records the pre-boarded issues in `merged_tasks` and `train_issues` without modifying the branch tip._

Adopting an in-progress train unlocks downstream tasks whose prerequisites are already boarded.

### Resume after a restart or crashed worker

Reconcile missing train worktrees and audit active claims after a restart using the illustrative command in Listing 5.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony resume --concert "$CONCERT_ID" --json
```

_Listing 5. Illustrative concert resume check. `resume` re-attaches missing train worktrees without clobbering uncommitted changes and marks claims with missing worktrees as `orphaned: true`._

Recover an orphaned claim while keeping the crashed worker's task branch using the illustrative command in Listing 6.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM to the orphaned issue number}"

git symphony reclaim --concert "$CONCERT_ID" --issue "$ISSUE_NUM" --reason "worker crashed" --json
```

_Listing 6. Illustrative recovery of an orphaned claim. The preserved task branch is re-attached automatically on the next `claim-next`._

Combining `resume` and `reclaim` restores a concert cleanly after context compaction or worker crashes without losing committed work.

### Resume a conductor event feed

Run `git symphony events` from a concert with an execution repository.
Reuse the same consumer name after a restart to resume delivery. Choose a
distinct name for each independent subscription. Read the entire
batch, durably record its receipt with your local decision inputs, and
acknowledge only after processing. A conductor that crashes before acknowledgement
receives the same receipt again. Treat every event as a wakeup hint and recheck
current claims, capacity, train head and release evidence before acting.

```bash
git symphony events --concert c1 --consumer east --json
git symphony events --concert c1 --consumer east --ack "$RECEIPT" --json
git symphony events --concert c1 --consumer east --pr 7 --head "$HEAD_SHA" --timeout 30 --json
```

_Illustrative sequence. Run the acknowledgement line only for a response
with `pending: true`. After processing, set RECEIPT to that response's
`receipt`, even if `duplicate` is true. A caught-up response with
`pending: false` has no receipt. Set HEAD_SHA to PR 7's full nonzero
40-digit commit ID. Add `--by LOGIN`
for a review instead of checks. Local reads need only Git. Remote reads
use the standalone gh-wait executable and authenticated gh._

For `events --pr`, these are optional observation sources. Missing
executables or unavailable observations can produce a pending receipt
with `health: gap` and exit status 0. Check the batch health even when
delivery succeeds. Verify both tools on PATH and GitHub authentication
before retrying.

Each pull reads committed concert state history since the last acknowledged
cursor. The optional GitHub step waits once for 1–600 seconds on the pinned
head, then reconciles the PR head and merge state with one snapshot. Allow
five seconds for subscription teardown and fifteen seconds for the snapshot.
The local cursor is sampled after that wait. The two sources describe
separate observations. Neither establishes the order of events across them.
A pending receipt is returned before any new wait. An acknowledgement
requires its exact object ID. Competing writes use Git compare-and-swap.
If another process advances the consumer ref, read the pending batch again.

The version 1 JSON envelope names the repository, concert, consumer, delivery
sequence, observed timestamp, state cursor, epoch and last processed receipt.
The pending commit ID is the receipt. Receipts remain in the local Git history
at `refs/symphony-events/v1/<concert>/<consumer>`, outside concert sync and
cleanup. Old concerts require no migration. Enabling the feed leaves the
operational refs, claims and release gates unchanged. If a shallow boundary
hides a parent before the feed reaches its cursor or the true root, delivery
stops without advancing the consumer. Fetch the missing concert history and
retry with the same consumer name.

Events carry stable content IDs. Local IDs include the state commit.
If a concert started without an execution repository, events preceding
the first binding retain `repository: null`. The batch identifies the
repository observed at delivery. A different live binding blocks replay
and acknowledgement. Use a new consumer for the new repository. If cleanup
removed the state ref, the original pending batch remains available for
replay and acknowledgement. Receipt writes verify the observed state ref
and consumer ref together. Retry a concurrent update with the same consumer.

A `worker_completed` observation represents boarding, and `capacity_released`
reports a merge, claimed park or reclaim transition that calls for release.
For merges and claimed parks the state commit can precede claim deletion.
If the slot still looks busy, record a bounded reconciliation retry before
acknowledging. Do not wait for another event to announce deletion. Check
ownership again on retry and surface a stuck release if it persists.
Unclaimed parks and older parks without claim evidence emit `state_changed`.
An unqualified issue number or an issue outside the bound execution
repository produces a `history_gap`. Neither establishes a local release.
The feed covers committed state history. A crash after claim deletion but
before the reclaim commit can leave no event. Reconcile live claims on
restart and before assuming a slot is free. Train and review
observations include the relevant source commit. GitHub IDs identify a
normalized result for one PR and head, not every underlying webhook.
Consecutive identical successful observations set `duplicate` and produce
no additional remote event. The observation time still advances. A merge
is reported once per PR and head across subscriptions for the same consumer.
Independent consumers can deduplicate merges by stable event ID. A gap in concert
history resets duplicate detection. Choose a new consumer if the concert
now targets a different repository. Damaged receipt fields or event IDs
prevent replay and acknowledgement. Both pending and acknowledged records
carry an integrity checksum over the entire compact JSON payload except the
checksum itself. To verify a pending CLI response, remove both `receipt`
(the commit ID added after persistence) and `integrity`. Compute SHA-256
over the remaining compact JSON in sorted key order without a trailing
newline and compare the hex digest with `integrity`.
This detects accidental changes, including a misplaced
cursor. It assumes trusted local writers. Anyone who can rewrite the ref can
recompute the checksum or restore an older record.

The feed checks the gh-wait 1.1.0 snapshot stream, run identity, pinned
revision, terminal record and process status. An interrupted or truncated
stream reports a gap even when the PR snapshot also reports a new head.
If the head moves away and returns before the snapshot, the supersession
records the intervening head. A confirmed merge of the pinned head still
appears separately. A supersession without a distinct valid head reports
a gap.
A review wake means a review was submitted.
It cannot establish approval.

`health: gap` indicates interrupted or unavailable observation, an invalid
wake or a break in the state chain. Reconcile the current state before
acknowledging. A disconnected wait may still have a confirmed `pr_merged`
event. `health: superseded` means start again with a newly verified head.
A healthy snapshot cannot prove that all intermediate provider changes
were delivered. Retain receipt IDs, including gaps, for later audit.

## Commands

Every `git symphony` subcommand maps to one role; operational mutations run under `git-locks`, as summarized in Table 5.

| Command | Role | Purpose and flags |
| --- | --- | --- |
| `init` | Setup | Initialize concert refs and initial train (`--concert`, `--roadmap` or `--dag-file` with `--plan-file`, `--repo`, `--sem-capacity`, `--allow-unadmitted-dag`, `--worktrees`, `--base`, `--train`, `--max-in-flight-trains`, `--adopt-train`, `--boarded`, `--verify-cmd`, `--remote`, `--train-max-issues`, `--train-max-files`, `--train-max-lines`, `--require-review`, `--no-review-gate`, `--json`). |
| `events` | Conductor | Receive or acknowledge events (`--concert`, `--consumer`, optional `--ack` or `--pr`, `--head`, `--timeout`, `--by`). |
| `status` | All | Inspect concert state, execution scope, active/in-flight/landed trains, `train_limits`, `review_policy`, `train_reviews`, claims, ejection holds, withheld ready tasks, discoveries, and admissible frontier (`--concert`, `--json`). |
| `frontier` | All | Compute the ranked admissible rolling frontier honoring transitive prerequisites, ejection holds, dispatch holds, and active resource reservations (`--concert`, `--json`). |
| `resume` | All | Reconcile missing train worktrees, audit orphaned and ejection-held claims, and display the admissible frontier (`--concert`, `--worktrees`, `--json`). |
| `claim-next` | Worker | Atomically claim the top admissible frontier task under `git-locks`, reserve its `.holds`/`.meters` in the qualified claim ref, and create or resume its task worktree (`--concert`, `--issue <owner/repo#N\|N>`, `--holder`, `--remote`, `--json`). Pass `--issue` to claim exactly that task if every admission rule allows it. |
| `merge-to-train` | Worker | Run concert `--verify-cmd` outside lock with TOCTOU tip re-verification under lock, enforce wave-boundary and hard train caps (`--train-max` tighten-only), refuse held or prerequisite-invalidated claims without losing work, merge `--no-ff` onto `active_train`, release reservations, and re-evaluate the frontier (`--concert`, `--issue`, `--branch`, `--remote`, `--train-max`, `--json`). |
| `park` / `unpark` | Worker / Dispatcher | Park a blocked task while keeping its branch, releasing its claim/resources, and filing a discovery ticket (`--concert`, `--issue`, `--kind`, `--reason`, `--evidence`, `--remote`, `--json`); unpark once resolved (`--concert`, `--issue`, `--reason`, `--json`). |
| `reclaim` | Recovery | Release an orphaned claim and its resource reservations while preserving its task branch (`--concert`, `--issue`, `--reason`, `--remote`, `--force`, `--json`; alias: `unclaim`). |
| `flip-train` | Conductor | Stack the next train off `active_train` and move the departing train to `in_flight_trains`; refuses when active train is empty, carries active ejection holds on boarded issues, or `in_flight_trains` has reached `max_in_flight_trains` (`--concert`, `--next`, `--json`). |
| `record-review` | Conductor | Append a commit-SHA-bound review attestation (`READY`, `CHANGES_REQUIRED`, `INVESTIGATION_REQUIRED`, or `BLOCKED`) for an active or in-flight train after verifying `--sha` matches live train HEAD (`--concert`, `--train`, `--reviewer`, `--verdict`, `--sha`, `--evidence`, `--json`). |
| `check-gate` | Conductor | Read-only deterministic release-gate check evaluating boarded issues, active ejection holds, current `READY` attestations for `state.review_policy` (default `baker-street`) plus any additional `--require-reviewer` flags, and optional PR CI/threads/reviews/admin-bypass state (`--concert`, `--train`, `--require-reviewer`, `--pr` or `--pr-gate-json`, `--json`). |
| `mark-landed` | Conductor | Record a train merged to the base branch after verifying commit ancestry against `--base-ref` and enforcing the concert's persisted `review_policy` (`--concert`, `--train`, `--base-ref`, `--json`). |
| `eject` | Conductor | Revert `-m 1` a verified boarded merge, park the issue, file a discovery, and place durable `ejection_holds` on all impacted merged and claimed descendants (`--concert`, `--train`, `--issue`, `--merge-sha`, `--reason`, `--json`). |
| `reconcile` | Conductor | Clear an ejection hold on an impacted task once every prerequisite is transitively satisfied and hold-free (`--concert`, `--issue`, `--reason`, `--json`). |
| `discoveries` / `discovery-add` / `discovery-resolve` | Dispatcher | Read (`--concert`, `--status`, `--json`), append (`--concert`, `--kind`, `--reason`, `--issue`, `--evidence`, `--json`), and resolve (`--concert`, `--id`, `--resolution`, `--json`; alias: `discovery-ack`) durable FIFO discovery tickets. |
| `refresh-dag` | Dispatcher | Atomically swap the `dag` ref, validate `execution_repo` and plan admission metadata, and bump `epoch` (`--concert`, `--roadmap` or `--dag-file` with `--plan-file`, `--repo`, `--sem-capacity`, `--allow-unadmitted-dag`, `--json`). |
| `sync` | Multi-clone | Atomically pull and push `refs/symphony/*` (including qualified and legacy claim refs) with `--force-with-lease` CAS (`--concert`, `--remote`, `--direction`, `--json`). |
| `cleanup` | Teardown | Remove managed worktrees, concert-owned branches, and concert refs (`--concert`, `--force`, `--json`). |

_Table 5. Complete `git symphony` subcommand reference. Mutating subcommands serialize through `git-locks` and emit machine-readable JSON when passed `--json`._

Pass `--help` to `git symphony` or any subcommand (plus `version` / `--version`) to inspect its exact usage and defaults.

You can run `merge-to-train`, `reclaim`, and `cleanup` from any directory of the repository, including the worktree that the command removes. After the command succeeds, change your shell to a directory that still exists before you run another command.

### Claim a specific task

A coordinator can assign one frontier task with `claim-next --issue`, as shown in the illustrative command in Listing 7. The option selects a task; it does not bypass any rule.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_ID="${ISSUE_ID:?set ISSUE_ID to owner/repo#N}"

git symphony claim-next --concert "$CONCERT_ID" --issue "$ISSUE_ID" --holder worker-1 --json
```

_Listing 7. Illustrative claim of a named task. The success JSON is the same as for `claim-next` without `--issue`._

If the task is not admissible, the command changes no ref, prints every violated rule on stderr, and exits `1`. With `--json` it also prints `{"event": "claim-refused", "concert_id": ..., "issue": ..., "rule": ..., "violations": [{"rule": ..., "detail": ...}]}` on stdout. The values of `rule` are `unknown-issue`, `already-claimed`, `ejection-hold`, `already-boarded`, `parked`, `done`, `opaque`, `untrusted`, `execution-scope`, `prerequisites`, `dispatch-hold`, `holds-conflict`, `meter-capacity`, `claim-contention` (retry), and `not-on-frontier`. An ambiguous bare number or malformed selector exits `2`.

### Teardown with `cleanup`

> [!WARNING]
> `git symphony cleanup` permanently deletes the concert's managed worktrees, concert-owned `train/<id>/*` and `symphony/<id>/*` branches, and `refs/symphony/concerts/<id>/*` refs. It refuses with exit `1` while any claim remains active unless `--force` is passed. Inspect `git symphony status --concert "$CONCERT_ID" --json` first to confirm all trains are landed and zero claims or uncommitted edits remain, and back up any branch you still need before running cleanup.

Run the illustrative teardown and verification commands in Listing 8 only after every train has landed on `main`.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony status --concert "$CONCERT_ID" --json
git symphony cleanup --concert "$CONCERT_ID"
```

_Listing 8. Illustrative pre-check and teardown for a finished concert. Confirming zero active claims and zero in-flight trains prevents losing unlanded work._

After cleanup finishes, `git worktree list` and `git for-each-ref "refs/symphony/concerts/${CONCERT_ID}"` return no entries for that concert.

### Exit codes

`git symphony` distinguishes domain refusals from usage or environment failures using the three exit codes in Table 6.

| Exit code | Meaning | Typical causes |
| --- | --- | --- |
| `0` | Success | Command completed cleanly (for `check-gate`, `ok: true` with zero refusals). |
| `1` | Domain refusal | Empty or resource-withheld frontier, missing admission evidence, anti-chain `wave_boundary` refusal, exceeded `train_limits`, failed `--verify-cmd` or TOCTOU tip mismatch, `flip-train` empty/ejection-held/backpressure refusal, `record-review` verdict or HEAD SHA mismatch, `check-gate` refusal, `mark-landed` ancestry or review-gate refusal, ejection hold blocking `merge-to-train` or `reconcile`, merge conflict aborted cleanly, active claims blocking `cleanup`, CAS rejection, or missing concert. |
| `2` | Usage or environment error | Invalid flags, zero or malformed `--train-max-issues` / `--train-max-files` / `--train-max-lines` / `--train-max` / `--max-in-flight-trains` / `--base-ref` / review policy, mutually exclusive `--pr` and `--pr-gate-json`, ambiguous numeric `--issue` selector, ambiguous multi-repo execution scope, or missing dependency (`git`, `git-locks`, `taskalisk`, or `gh` when using `check-gate --pr`). |

_Table 6. Process exit codes for `git-symphony`. Callers can distinguish retryable domain refusals (`1`) from broken setups or invalid arguments (`2`)._

Check exit status before parsing stdout in automated worker and conductor loops.

## Testing

All lint and test suites run inside a hermetic, copy-in, offline Docker container (`--network=none`, read-only rootfs, zero host bind mounts, zero git remotes) enforced by [`@git-stunts/docker-guard`](https://github.com/git-stunts/docker-guard). Run the runnable Make targets in Listing 9 from the repository root with Docker running.

```bash
make lint
make test
make test-repeat
```

_Listing 9. Runnable Docker-guarded verification targets. `make lint` runs `bash -n`, `shellcheck --severity=style --check-sourced`, `cargo fmt --all --check`, and `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`; `make test` runs boundary, Rust workspace, and black-box CLI suites (including claim-selector coverage); `make test-repeat` executes three consecutive determinism passes._

Running `make test-container` directly on the host fails closed with `HOST EXECUTION PROHIBITED` (exit `2`), confirming the container guard stays active.

### Clocks and lock retries

`ClockAdapter` implements `ClockPort` for timestamps and Git commit dates.
`SYMPHONY_NOW` still accepts Unix seconds or an ISO timestamp. A numeric
override produces a Git date of `<seconds> +0000`. An ISO override retains its offset and fractional seconds and passes
through unchanged in both timestamp and Git date methods.

For `LockAdapter::acquire`, `SYMPHONY_LOCK_WAIT` sets a monotonic budget in seconds.
Even zero allows one immediate claim. After contention, the adapter waits
up to 50 ms or the remaining budget, whichever is shorter. It checks the
deadline again on wake. The budget limits retries. An already running
`git-locks` command can finish after the deadline. The separate `run_with_lock` path
delegates waiting to `git-locks with --wait`.

Library callers can pass a `LockWait` scheduler to `LockAdapter::acquire_with`.
An early wake permits a retry while time remains. Returning an interrupted
I/O error cancels the wait. The CLI uses the system monotonic clock.
Run `make test` to check the manual scheduler and real lock adapter together.

## License

`git-symphony` is licensed under [Apache 2.0](LICENSE). Attribution notices are listed in [NOTICE](NOTICE).
