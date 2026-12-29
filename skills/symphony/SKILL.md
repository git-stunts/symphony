---
name: symphony
description: >-
  Orchestrate rolling-frontier merge trains on Taskalisk `issue-dag/2` DAGs
  using `git-symphony` (`refs/symphony/*` guarded by `git-locks`). Use when
  launching a merge train concert, resuming or adopting an in-progress train,
  or acting as a Worker, Train Conductor, or DAG Dispatcher.
---

# Symphony

`git symphony` runs rolling-frontier merge trains over Taskalisk `issue-dag/2` DAGs. Every state transition stores JSON in commit-backed Git refs under `refs/symphony/*` with `git update-ref` compare-and-swap (CAS), serialized by `git-locks` (`GIT_LOCKS_STORE=self`).

## Invariants

All symphony participants obey the four invariants in Table 1 so concurrent concerts and workers cannot race or corrupt `main`.

| Invariant | Mechanism |
| --- | --- |
| Ref layout | Shared repo-wide claims live at `refs/symphony/claims/q/<enc_owner>/<enc_repo>/<issue_num>` (with upgrade support for legacy numeric `refs/symphony/claims/<issue_num>`) and coordinate cross-clone resource admission via `refs/symphony/admission`; per-concert state lives at `refs/symphony/concerts/<concert_id>/{dag,state,discoveries}`; branches live at `train/<concert_id>/<slug>` and `symphony/<concert_id>/<enc_owner>/<enc_repo>/issue-<num>`. |
| Execution scope & admission | Every concert binds one `execution_repo` (foreign nodes stay prerequisites only); `claim-next` enforces Taskalisk dispatch holds, exact/subtree `.holds`, and `.meters` capacities, refusing saved `dag.json` inputs lacking `--plan-file` (unless `--allow-unadmitted-dag` is passed) and refusing ambiguous bare numeric `--issue` selectors. |
| Ejection holds | `eject` records durable `ejection_holds` on impacted merged and claimed descendants (surviving `resume`), blocking downstream unlocks and stale `merge-to-train` until prerequisites are restored and `reconcile` (or re-ejection and re-boarding) clears the hold. |
| Admission lock | Every mutating `git symphony` command acquires its `git-locks` keys in `GIT_LOCKS_STORE=self` and bumps `state.epoch` atomically. |
| Main stays clean | Workers merge only onto the concert's active train worktree; only the Train Conductor opens PRs targeting `main`, runs merge gates, and lands trains. |
| Separated planes | Each agent holds one role at a time: Worker (execution), Train Conductor (release), or DAG Dispatcher (graph control). |

_Table 1. Core `git-symphony` coordination invariants. Violating any boundary breaks lock serialization or cross-concert isolation._

Keep these invariants intact before running any mutating subcommand.

## Starting, adopting, or resuming a concert

Choose fresh initialization, train adoption, or post-restart resume depending on whether a train branch or concert state already exists.

### Fresh concert

Initialize a brand-new concert from a live Taskalisk roadmap with the illustrative command in Listing 1. For offline or pinned runs, pass `--dag-file "$DAG_FILE" --plan-file "$PLAN_FILE"` (plus repeatable `--sem-capacity name=N` and optional `--repo owner/repo`) instead of `--roadmap`, and pass `--remote origin` to enable cross-clone atomic CAS on claims.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ROADMAP_REF="${ROADMAP_REF:?set ROADMAP_REF to owner/repo#N}"
WT_DIR="${WT_DIR:?set WT_DIR to a worktree parent directory}"

git symphony init --concert "$CONCERT_ID" --roadmap "$ROADMAP_REF" --worktrees "$WT_DIR"
```

_Listing 1. Illustrative fresh concert initialization. `init` creates the concert refs and initial `train/<id>/a` worktree._

Confirm `git symphony status --concert "$CONCERT_ID" --json` reports the expected frontier before launching workers.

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

Own only task implementation and boarding onto `active_train`. Leave DAG edits, PR creation, and `main` merges to the other roles.

1. Claim the top ready task with the illustrative command in Listing 5. Exit `1` means the rolling frontier is currently empty; stop or wait for the next epoch.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
WORKER_ID="${WORKER_ID:?set WORKER_ID first}"

git symphony claim-next --concert "$CONCERT_ID" --holder "$WORKER_ID" --json
```

_Listing 5. Illustrative worker task claim. `claim-next` returns the task's `branch` and isolated `worktree` path._

   When a coordinator assigned you a specific task, add `--issue "$ISSUE_ID"` (`owner/repo#N`). The command then claims exactly that task, or exits `1` with the violated rule on stderr and, with `--json`, in `.rule` on stdout (for example `prerequisites`, `already-claimed`, `holds-conflict`, or `parked`). Report a refusal to the coordinator; do not claim a different task instead. Retry only when `.rule` is `claim-contention`.

2. Implement RED to GREEN strictly inside the returned `worktree` on `branch`: write a failing test observing the contract, implement the fix or feature, run focused checks until green, and commit verified changes cleanly on `branch`.

3. Board the verified branch onto the active train with the illustrative command in Listing 6. On merge conflict (exit `1`), `merge-to-train` aborts cleanly leaving the train worktree untouched; merge `active_train.branch` into `$TASK_BRANCH`, resolve conflicts, re-verify tests, and retry `merge-to-train`. On success, read `newly_unlocked` and `train_ready_to_depart`, notify the Train Conductor when `train_ready_to_depart` is `true`, and loop to Step 1.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM first}"
TASK_BRANCH="${TASK_BRANCH:?set TASK_BRANCH first}"

git symphony merge-to-train --concert "$CONCERT_ID" --issue "$ISSUE_NUM" --branch "$TASK_BRANCH" --json
```

_Listing 6. Illustrative merge onto the active train. Boarding immediately refreshes the rolling frontier for all waiting workers._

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

Own train stacking, local gates, PR lifecycle, review, `main` merge, and ejection. Never edit issue DAG frontmatter directly; file a discovery ticket instead.

1. Flip to a stacked next train before departure using the illustrative command in Listing 8 so workers keep boarding onto the new `active_train` while the departing train moves to `in_flight_trains`.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony flip-train --concert "$CONCERT_ID" --json
```

_Listing 8. Illustrative train flip. Pass `--next "$NEXT_SLUG"` only when overriding the automatic alphabetical slug._

2. Run the repository's full required checks locally in the departing train worktree so the push passes on the first try. If a specific boarded issue breaks the train, eject it cleanly with the illustrative command in Listing 9; `eject` automatically places durable `ejection_holds` on `impacted_merged` and this concert's `impacted_claimed` tasks (reporting any other concert's claims separately under `impacted_foreign_claimed`). Once the ejected prerequisite is restored, revalidate impacted merged descendants that remained on the train and clear each hold in dependency order with `git symphony reconcile --concert "$CONCERT_ID" --issue "$IMPACTED_ISSUE" --reason "$REASON" --json`; if a task was itself ejected via `git revert -m 1`, explicitly restore its reverted patch (for example, by reverting the eject revert commit or reapplying its commits) and verify the expected files before treating it as boarded again rather than blindly re-merging the unchanged task branch.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
TRAIN_SLUG="${TRAIN_SLUG:?set TRAIN_SLUG first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM first}"
MERGE_SHA="${MERGE_SHA:?set MERGE_SHA first}"
EJECT_REASON="${EJECT_REASON:?set EJECT_REASON first}"

git symphony eject --concert "$CONCERT_ID" --train "$TRAIN_SLUG" --issue "$ISSUE_NUM" \
  --merge-sha "$MERGE_SHA" --reason "$EJECT_REASON" --json
```

_Listing 9. Illustrative ejection of a broken boarded merge. `eject` validates that `(concert, train, issue, merge_sha)` match exactly one current boarding on that train before running `git revert -m 1`, parking the issue, and filing a discovery ticket._

3. Push the departing train branch and open one PR targeting `main` listing `Closes owner/repo#N` for every boarded issue in `train_issues[slug]`. Run required review gates, wait for CI and bot checks with event-driven waits (`gh-wait` or `gh event listen`) without polling, fix any review findings RED to GREEN on the departing train branch, verify `taskalisk gate` and human merge authorization, and merge to `main` with `--merge`.

4. Record landing with the illustrative command in Listing 10, then fetch `origin/main` and forward-merge `origin/main` into the next stacked train worktree so it stays current.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
TRAIN_SLUG="${TRAIN_SLUG:?set TRAIN_SLUG first}"

git symphony mark-landed --concert "$CONCERT_ID" --train "$TRAIN_SLUG" --json
```

_Listing 10. Illustrative landing record. Pass the short train slug (such as `b` or `c`), not the full branch name._

Conductor completion criterion: the departing train PR is merged to `main`, `mark-landed` succeeded, `origin/main` is forward-merged into the active train, and any ejected task has its discovery ticket and impacted dependents accounted for.

## Role 3: DAG Dispatcher (control plane)

Own the Taskalisk graph and the durable `discoveries` FIFO queue. Never commit code to train or task branches.

1. Drain open discoveries in FIFO order using the illustrative command in Listing 11.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony discoveries --concert "$CONCERT_ID" --status open --json
```

_Listing 11. Illustrative FIFO discovery drain. Inspect each ticket's `kind`, `reason`, `evidence`, and preserved `branch`._

2. Verify evidence and update the Taskalisk graph following Taskalisk *Propose, then apply* for any `taskalisk edit` (`--add-edge` or `--remove-edge`) or new task issue creation.

3. Refresh the concert DAG and resolve handled tickets using the illustrative commands in Listing 12.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ROADMAP_REF="${ROADMAP_REF:?set ROADMAP_REF to owner/repo#N}"
TICKET_ID="${TICKET_ID:?set TICKET_ID to D-NNN}"
RESOLUTION="${RESOLUTION:?set RESOLUTION to a summary of what changed}"

git symphony refresh-dag --concert "$CONCERT_ID" --roadmap "$ROADMAP_REF" --json
git symphony discovery-resolve --concert "$CONCERT_ID" --id "$TICKET_ID" --resolution "$RESOLUTION" --json
```

_Listing 12. Illustrative DAG refresh and ticket resolution. Pass `--dag-file "$DAG_FILE"` instead of `--roadmap` for offline DAGs._

4. Unpark unblocked tasks using the illustrative command in Listing 13 so workers claim them on the next `claim-next` and resume their preserved branch automatically.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_NUM="${ISSUE_NUM:?set ISSUE_NUM first}"
RESOLUTION="${RESOLUTION:?set RESOLUTION first}"

git symphony unpark --concert "$CONCERT_ID" --issue "$ISSUE_NUM" --reason "$RESOLUTION" --json
```

_Listing 13. Illustrative unparking of a resolved task. Unparking restores the task to the rolling frontier once its prerequisites are satisfied._

Dispatcher completion criterion: every open discovery ticket is either resolved (`discovery-resolve` exited `0`) after `refresh-dag` and `unpark` (when applicable) or explicitly deferred with recorded evidence awaiting human approval.

## Multi-clone sync and teardown

Synchronize concert refs and claims across separate clones with atomic `--force-with-lease` CAS using the illustrative command in Listing 14.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony sync --concert "$CONCERT_ID" --remote origin --json
```

_Listing 14. Illustrative multi-clone ref synchronization. CAS rejection exits `1` so callers can re-read state and retry safely._

> [!WARNING]
> `git symphony cleanup` permanently deletes managed worktrees, concert-owned branches, and `refs/symphony/concerts/<id>/*` refs. Confirm all trains have landed and zero active claims remain via `git symphony status --concert "$CONCERT_ID" --json` before running Listing 15.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony cleanup --concert "$CONCERT_ID"
```

_Listing 15. Illustrative concert teardown. `cleanup` refuses with exit `1` if any claim ref is still active._

Verify cleanup completed by confirming `git worktree list` no longer lists any worktrees for `$CONCERT_ID`.
