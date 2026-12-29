---
name: symphony
description: >-
  Orchestrate rolling-frontier merge trains on Taskalisk `issue-dag/2` DAGs
  using `git-symphony` (`refs/symphony/*` guarded by `git-locks`). Use when
  launching a merge train concert, resuming or adopting an in-progress train,
  or acting as a Worker, Train Conductor, or DAG Dispatcher.
---

# Symphony

`git symphony` runs rolling-frontier merge trains over Taskalisk `issue-dag/2` DAGs. Every mutating transition stores JSON in commit-backed Git refs under `refs/symphony/*` with `git update-ref` compare-and-swap (CAS), serialized by `git-locks` (`GIT_LOCKS_STORE=self`).

## Invariants

All symphony participants obey the invariants in Table 1 so concurrent concerts and workers cannot race, mix dependent waves onto one train, land unreviewed commits, or corrupt `main`.

| Invariant | Mechanism |
| --- | --- |
| Ref layout | Shared repo-wide claims live at `refs/symphony/claims/q/<enc_owner>/<enc_repo>/<issue_num>` (with upgrade support for legacy numeric `refs/symphony/claims/<issue_num>`) and coordinate cross-clone resource admission via `refs/symphony/admission`; per-concert state (including `train_limits`, `verify_cmd`, `review_policy`, `train_reviews`, and `ejection_holds`) lives at `refs/symphony/concerts/<concert_id>/{dag,state,discoveries}`; branches live at `train/<concert_id>/<slug>` and `symphony/<concert_id>/<enc_owner>/<enc_repo>/issue-<num>`. |
| Execution scope & admission | Every concert binds one `execution_repo` (foreign nodes stay prerequisites only); `claim-next` enforces Taskalisk dispatch holds, exact/subtree `.holds`, and `.meters` capacities, refusing saved `dag.json` inputs lacking `--plan-file` (unless `--allow-unadmitted-dag` is passed) and refusing ambiguous bare numeric `--issue` selectors. |
| Wave boundary & hard boarding caps | Every train carries a single anti-chain wave: `merge-to-train` refuses with exit `1` (`reason: "wave_boundary"`, `train_ready_to_depart: true`) when any direct or transitive prerequisite is already boarded on `active_train`, and enforces persisted `train_limits` (`--train-max-issues` default `5`, optional `--train-max-files`, optional `--train-max-lines`; `--train-max` / `SYMPHONY_TRAIN_MAX` only tightens). |
| Pre-boarding verification | When `init --verify-cmd <cmd>` is set, `merge-to-train` runs `<cmd>` outside `git-locks` in a clean task worktree and re-verifies the branch tip SHA and worktree cleanliness under lock (TOCTOU guard) before merging. |
| Backpressure & departure guards | `flip-train` refuses with exit `1` when `active_train` has zero boarded issues, carries active `ejection_holds` on boarded issues, or `in_flight_trains` has reached `train_limits.max_in_flight_trains` (configured via `init --max-in-flight-trains`, default `1`). |
| Review gate & ancestry-verified landing | Every departing train PR requires a fresh Baker Street review on the exact HEAD SHA recorded via `record-review` and verified with `check-gate` (zero unresolved review threads, passing CI, no `--admin` or bypass merges); `mark-landed` verifies Git commit ancestry against `--base-ref` (default `base_branch` / remote base ref) and enforces `review_policy` (configured at `init` via `--require-review` / `--no-review-gate`, defaulting fail-closed to `baker-street`). |
| Ejection holds & anti-weakening | When stacked waves or boarded tasks collide or break checks, `eject` the offending task(s) cleanly rather than weakening tests or adding gate exemptions; `eject` records durable `ejection_holds` on impacted merged and claimed descendants until prerequisites are restored and `reconcile` (or re-ejection and re-boarding) clears the hold. |
| Admission lock | Every mutating `git symphony` command acquires its `git-locks` keys in `GIT_LOCKS_STORE=self` and bumps `state.epoch` atomically. |
| Main stays clean | Workers merge only onto the concert's active train worktree; only the Train Conductor opens PRs targeting `main`, runs review and release gates, and lands trains. |
| Separated planes | Each agent holds one role at a time: Worker (execution), Train Conductor (release), or DAG Dispatcher (graph control). |

_Table 1. Core `git-symphony` coordination and quality-gate invariants. Violating any boundary breaks lock serialization, review integrity, or cross-concert isolation._

Keep these invariants intact before running any mutating subcommand.

## Starting, adopting, or resuming a concert

Choose fresh initialization, train adoption, or post-restart resume depending on whether a train branch or concert state already exists.

### Fresh concert

Initialize a brand-new concert from a live Taskalisk roadmap with the illustrative command in Listing 1. Configure hard boarding caps (`--train-max-issues`, default `5`; optional `--train-max-files` and `--train-max-lines`), in-flight backpressure (`--max-in-flight-trains`, default `1`), pre-boarding verification (`--verify-cmd`), and required reviewers (`--require-review`, repeatable, defaulting fail-closed to `baker-street`; opt out only at `init` via `--no-review-gate`). For offline or pinned runs, pass `--dag-file "$DAG_FILE" --plan-file "$PLAN_FILE"` (plus repeatable `--sem-capacity name=N` and optional `--repo owner/repo`) instead of `--roadmap`, and pass `--remote origin` to enable cross-clone atomic CAS on claims.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ROADMAP_REF="${ROADMAP_REF:?set ROADMAP_REF to owner/repo#N}"
WT_DIR="${WT_DIR:?set WT_DIR to a worktree parent directory}"

git symphony init --concert "$CONCERT_ID" --roadmap "$ROADMAP_REF" --worktrees "$WT_DIR" \
  --train-max-issues 5 --train-max-files 40 --train-max-lines 1500 \
  --max-in-flight-trains 1 --verify-cmd "make lint" --require-review baker-street
```

_Listing 1. Illustrative fresh concert initialization with hard caps, backpressure, pre-boarding verification, and review policy. `init` creates the concert refs and initial `train/<id>/a` worktree._

Confirm `git symphony status --concert "$CONCERT_ID" --json` reports the expected frontier, `train_limits`, and `review_policy` before launching workers.

### Adopt an in-progress train branch

Attach a concert to an existing train branch (such as `train/b`) that already holds boarded work using the illustrative command in Listing 2.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
DAG_FILE="${DAG_FILE:?set DAG_FILE to a compiled dag.json path}"
PLAN_FILE="${PLAN_FILE:?set PLAN_FILE to the matching taskalisk plan NDJSON or receipt path}"

git symphony init --concert "$CONCERT_ID" --dag-file "$DAG_FILE" --plan-file "$PLAN_FILE" \
  --adopt-train train/b --boarded 39,40,41,42,43,44,51,52,53 --json
```

_Listing 2. Illustrative adoption of an in-progress train branch. `init` preserves the existing branch tip, populates `merged_tasks` and `train_issues`, and unlocks downstream tasks immediately._

Inspect the returned JSON to confirm the pre-boarded issues are recorded and the remaining frontier is non-empty.

### Resume an in-progress concert

Reconcile worktrees and inspect orphaned claims after a restart, context compaction, or wiped worktree directory using the illustrative command in Listing 3.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony resume --concert "$CONCERT_ID" --json
```

_Listing 3. Illustrative concert resume check. `resume` re-attaches missing `active_train` and `in_flight_trains` worktrees without clobbering uncommitted edits and flags claims whose worktrees disappeared as `orphaned: true`._

Recover an orphaned claim while keeping the crashed worker's task branch with the illustrative command in Listing 4.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM to the orphaned issue number}"

git symphony reclaim --concert "$CONCERT_ID" --issue "$ISSUE_NUM" --reason "orphaned after crash" --json
```

_Listing 4. Illustrative recovery of an orphaned claim. The next `claim-next` re-attaches the preserved branch (`resumed_branch: true`)._

Once orphaned claims are reclaimed, workers can resume claiming from the rolling frontier immediately.

## Role 1: Worker (execution plane)

Own only task implementation and boarding onto `active_train`. Leave DAG edits, PR creation, review attestation, and `main` merges to the other roles.

1. Claim the top ready task with the illustrative command in Listing 5. Exit `1` means the rolling frontier is currently empty or resource-withheld; stop or wait for the next epoch.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
WORKER_ID="${WORKER_ID:?set WORKER_ID first}"

git symphony claim-next --concert "$CONCERT_ID" --holder "$WORKER_ID" --json
```

_Listing 5. Illustrative worker task claim. `claim-next` returns the task's `branch` and isolated `worktree` path._

   When a coordinator assigned you a specific task, add `--issue "$ISSUE_ID"` (`owner/repo#N`). The command then claims exactly that task, or exits `1` with the violated rule on stderr and, with `--json`, in `.rule` on stdout (for example `prerequisites`, `already-claimed`, `holds-conflict`, or `parked`). Report a refusal to the coordinator; do not claim a different task instead. Retry only when `.rule` is `claim-contention`.

2. Implement RED to GREEN strictly inside the returned `worktree` on `branch`: write a failing test observing the contract, implement the fix or feature, run focused checks until green, commit verified changes cleanly on `branch`, and leave the task worktree clean (required by concert `--verify-cmd` checks).

3. Board the verified branch onto the active train with the illustrative command in Listing 6. Handle each refusal cleanly because `merge-to-train` preserves your claim, branch, and worktree on every exit `1`:
   - **Pre-boarding `--verify-cmd` failure or TOCTOU tip mismatch**: `merge-to-train` executes `state.verify_cmd` outside `git-locks` in the clean task worktree and re-verifies the branch tip SHA and worktree cleanliness under lock before merging. Fix the failing check or dirty tree, commit cleanly, and retry `merge-to-train`.
   - **Anti-chain wave boundary (`reason: "wave_boundary"`, `train_ready_to_depart: true`)**: a direct or transitive prerequisite is already boarded on `active_train`. Notify the Train Conductor to run `git symphony flip-train --concert "$CONCERT_ID"`, then retry `merge-to-train` onto the new stacked train.
   - **Hard boarding caps (`train_limits.max_issues`, `max_files`, `max_lines`)**: boarding would exceed the concert's persisted caps (`--train-max` / `SYMPHONY_TRAIN_MAX` may only tighten, never bypass, `max_issues`). When `active_train` already holds boarded issues and a fresh train can fit the candidate, notify the Train Conductor to run `flip-train`, then retry `merge-to-train`. If a single candidate task alone exceeds `max_files` or `max_lines` on an empty train (`flip-train` refuses an empty train with `TrainEmpty`), split or reduce the task, raise the cap, or `park` it for the Dispatcher.
   - **Merge conflict**: `merge-to-train` aborts cleanly leaving the train worktree untouched; merge `active_train.branch` into `$TASK_BRANCH`, resolve conflicts, re-verify tests, and retry `merge-to-train`.
   - **Success (exit `0`)**: read `newly_unlocked` and `train_ready_to_depart`, notify the Train Conductor when `train_ready_to_depart` is `true`, and loop to Step 1.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM first}"
TASK_BRANCH="${TASK_BRANCH:?set TASK_BRANCH first}"

git symphony merge-to-train --concert "$CONCERT_ID" --issue "$ISSUE_NUM" --branch "$TASK_BRANCH" --json
```

_Listing 6. Illustrative merge onto the active train. Boarding runs any concert `--verify-cmd`, enforces wave-boundary and hard size caps, and refreshes the rolling frontier immediately on success._

   `merge-to-train` is safe to run from inside the task worktree, but it removes that worktree when it is clean. Change to a directory that still exists (such as the main checkout) before the next command.

4. Park immediately on any blocker or DAG defect using the illustrative command in Listing 7. `park` preserves the branch, enqueues a durable ticket in `discoveries`, and releases the claim so you loop immediately to Step 1.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM first}"
PARK_KIND="${PARK_KIND:?set PARK_KIND to failed, missing-edge, new-task, or blocked}"
PARK_REASON="${PARK_REASON:?set PARK_REASON to a concise factual cause}"

git symphony park --concert "$CONCERT_ID" --issue "$ISSUE_NUM" \
  --kind "$PARK_KIND" --reason "$PARK_REASON" --json
```

_Listing 7. Illustrative parking of a blocked task. Add `--evidence "$EVIDENCE_FILE"` when attaching a log or reproduction artifact._

Worker completion criterion: every claimed task is either boarded onto `active_train` with green checks (`merge-to-train` exited `0`) or parked with a durable discovery ticket (`park` exited `0`), and no claim ref remains orphaned.

## Role 2: Train Conductor (release plane)

Own train stacking, local gates, PR lifecycle, mandatory fresh Baker Street review attestation, release-gate verification, `main` merge, and ejection. Never edit issue DAG frontmatter directly; file a discovery ticket instead.

1. Flip to a stacked next train before departure using the illustrative command in Listing 8 so workers keep boarding onto the new `active_train` while the departing train moves to `in_flight_trains`. `flip-train` refuses with exit `1` when `active_train` has zero boarded issues, when any boarded issue on `active_train` carries an active ejection hold, or when `in_flight_trains` has reached `train_limits.max_in_flight_trains` (default `1` — land the current in-flight train before flipping another).

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony flip-train --concert "$CONCERT_ID" --json
```

_Listing 8. Illustrative train flip. Pass `--next "$NEXT_SLUG"` only when overriding the automatic alphabetical slug._

2. Run the repository's full required checks locally in the departing train worktree so the push passes on the first try. **Anti-weakening rule**: when stacked waves or boarded issues collide or break checks during train reconciliation, run `git symphony eject` (Listing 9) on the offending task(s) cleanly so workers fix them in isolation; never weaken tests, delete assertions, skip checks, or add gate exemptions to force CI green. `eject` automatically places durable `ejection_holds` on `impacted_merged` and this concert's `impacted_claimed` tasks (reporting any other concert's claims separately under `impacted_foreign_claimed`). Once the ejected prerequisite is restored, revalidate impacted merged descendants that remained on the train and clear each hold in dependency order with `git symphony reconcile --concert "$CONCERT_ID" --issue "$IMPACTED_ISSUE" --reason "$REASON" --json`; if a task was itself ejected via `git revert -m 1`, explicitly restore its reverted patch (for example, by reverting the eject revert commit or reapplying its commits) and verify the expected files before treating it as boarded again rather than blindly re-merging the unchanged task branch.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
TRAIN_SLUG="${TRAIN_SLUG:?set TRAIN_SLUG first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM first}"
MERGE_SHA="${MERGE_SHA:?set MERGE_SHA first}"
EJECT_REASON="${EJECT_REASON:?set EJECT_REASON first}"

git symphony eject --concert "$CONCERT_ID" --train "$TRAIN_SLUG" --issue "$ISSUE_NUM" \
  --merge-sha "$MERGE_SHA" --reason "$EJECT_REASON" --json
```

_Listing 9. Illustrative ejection of a broken or colliding boarded merge. `eject` validates that `(concert, train, issue, merge_sha)` match exactly one current boarding on that train before running `git revert -m 1`, parking the issue, and filing a discovery ticket._

3. Push the departing train branch and open one PR targeting `main` listing `Closes owner/repo#N` for every boarded issue in `train_issues[slug]`. Run a **fresh Baker Street review** against the exact departing train HEAD SHA and record its verdict with the illustrative command in Listing 10 (`--verdict` is one of `READY`, `CHANGES_REQUIRED`, `INVESTIGATION_REQUIRED`, or `BLOCKED`). Wait for CI and bot reviews with event-driven waits (`gh-wait`) without polling. For every finding or review thread, push verified RED-to-GREEN fixes on the departing train branch (or `eject` a colliding task), resolve every review thread, re-run the fresh Baker Street review against the new HEAD SHA, and re-record it with `record-review` (any new commit makes prior attestations stale).

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
TRAIN_SLUG="${TRAIN_SLUG:?set TRAIN_SLUG first}"
HEAD_SHA="${HEAD_SHA:?set HEAD_SHA to the departing train HEAD commit SHA}"
EVIDENCE_REF="${EVIDENCE_REF:?set EVIDENCE_REF to the Baker Street receipt path or URL}"

git symphony record-review --concert "$CONCERT_ID" --train "$TRAIN_SLUG" \
  --reviewer baker-street --verdict READY --sha "$HEAD_SHA" \
  --evidence "$EVIDENCE_REF" --json
```

_Listing 10. Illustrative commit-SHA-bound Baker Street review attestation. `record-review` verifies `--sha` matches the live train branch HEAD before appending the attestation to `state.train_reviews`._

4. Verify every release gate with `git symphony check-gate` (Listing 11) before merging the departing train PR. `check-gate` evaluates the concert's persisted `review_policy` (defaulting fail-closed to `baker-street`; empty when initialized with `--no-review-gate`) plus any additional repeatable `--require-reviewer <name>` flags without replacing configured policy reviewers, or `--pr-gate-json <file>` for offline gate fixtures. **No `--admin` or bypass merges**: never pass `--admin` or bypass branch protections over unresolved review threads, `CHANGES_REQUESTED`, or failing/pending CI; instead, resolve every review thread, fix every failing check, record a fresh `READY` Baker Street review on the final HEAD SHA, confirm `check-gate` exits `0` (`ok: true`), confirm human/standing merge authorization, and merge to `main` with `--merge`.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
TRAIN_SLUG="${TRAIN_SLUG:?set TRAIN_SLUG first}"
PR_NUM="${PR_NUM:?set PR_NUM to the departing train pull request number}"

git symphony check-gate --concert "$CONCERT_ID" --train "$TRAIN_SLUG" --pr "$PR_NUM" --json
```

_Listing 11. Illustrative pre-merge release-gate check. `check-gate` exits `0` only when boarded issues are non-empty, zero ejection holds remain, every required reviewer has a current `READY` attestation on HEAD, and the PR has matching head SHA, passing CI, `0` unresolved review threads, no `CHANGES_REQUESTED`, and no `admin_bypass`._

5. Fetch `origin/main` so local Git history contains the merged commits, record landing with the illustrative command in Listing 12, and forward-merge `origin/main` into the next stacked train worktree so it stays current. `mark-landed` verifies commit ancestry for every non-ejected boarded merge against `--base-ref` (defaulting to the concert's `base_branch` or remote base ref) and enforces the concert's persisted `review_policy` (configured at `init` via `--require-review` / `--no-review-gate`, defaulting fail-closed to `baker-street`).

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
TRAIN_SLUG="${TRAIN_SLUG:?set TRAIN_SLUG first}"

git fetch origin main
git symphony mark-landed --concert "$CONCERT_ID" --train "$TRAIN_SLUG" --base-ref origin/main --json
```

_Listing 12. Illustrative ancestry-verified and review-gated landing record. Pass the short train slug (such as `b` or `c`), not the full branch name._

Conductor completion criterion: a fresh Baker Street review is recorded on the final departing train HEAD SHA (`record-review` exited `0`), `check-gate --pr` exited `0` with zero unresolved threads and no `--admin` bypass, the PR merged to `main` with `--merge`, `mark-landed` exited `0` with verified base-branch ancestry, `origin/main` is forward-merged into the active train, and every colliding or broken task was cleanly ejected (never masked by weakened tests or gate exemptions) with its discovery ticket and impacted dependents accounted for.

## Role 3: DAG Dispatcher (control plane)

Own the Taskalisk graph and the durable `discoveries` FIFO queue. Never commit code to train or task branches.

1. Drain open discoveries in FIFO order using the illustrative command in Listing 13.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony discoveries --concert "$CONCERT_ID" --status open --json
```

_Listing 13. Illustrative FIFO discovery drain. Inspect each ticket's `kind`, `reason`, `evidence`, and preserved `branch`._

2. Verify evidence and update the Taskalisk graph following Taskalisk *Propose, then apply* for any `taskalisk edit` (`--add-edge` or `--remove-edge`) or new task issue creation.

3. Refresh the concert DAG and resolve handled tickets using the illustrative commands in Listing 14.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ROADMAP_REF="${ROADMAP_REF:?set ROADMAP_REF to owner/repo#N}"
TICKET_ID="${TICKET_ID:?set TICKET_ID to D-NNN}"
RESOLUTION="${RESOLUTION:?set RESOLUTION to a summary of what changed}"

git symphony refresh-dag --concert "$CONCERT_ID" --roadmap "$ROADMAP_REF" --json
git symphony discovery-resolve --concert "$CONCERT_ID" --id "$TICKET_ID" --resolution "$RESOLUTION" --json
```

_Listing 14. Illustrative DAG refresh and ticket resolution. Pass `--dag-file "$DAG_FILE" --plan-file "$PLAN_FILE"` instead of `--roadmap` for offline DAGs._

4. Unpark unblocked tasks using the illustrative command in Listing 15 so workers claim them on the next `claim-next` and resume their preserved branch automatically.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM to the parked issue number}"
RESOLUTION="${RESOLUTION:?set RESOLUTION first}"

git symphony unpark --concert "$CONCERT_ID" --issue "$ISSUE_NUM" --reason "$RESOLUTION" --json
```

_Listing 15. Illustrative unparking of a resolved task. Unparking restores the task to the rolling frontier once its prerequisites are satisfied._

Dispatcher completion criterion: every open discovery ticket is either resolved (`discovery-resolve` exited `0`) after `refresh-dag` and `unpark` (when applicable) or explicitly deferred with recorded evidence awaiting human approval.

## Multi-clone sync and teardown

Synchronize concert refs and claims across separate clones with atomic `--force-with-lease` CAS using the illustrative command in Listing 16.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony sync --concert "$CONCERT_ID" --remote origin --json
```

_Listing 16. Illustrative multi-clone ref synchronization. CAS rejection exits `1` so callers can re-read state and retry safely._

> [!WARNING]
> `git symphony cleanup` permanently deletes managed worktrees, concert-owned branches, and `refs/symphony/concerts/<id>/*` refs. Confirm all trains have landed and zero active claims remain via `git symphony status --concert "$CONCERT_ID" --json` before running Listing 17.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony cleanup --concert "$CONCERT_ID"
```

_Listing 17. Illustrative concert teardown. `cleanup` refuses with exit `1` if any claim ref is still active unless `--force` is passed._

Verify cleanup completed by confirming `git worktree list` no longer lists any worktrees for `$CONCERT_ID`.
