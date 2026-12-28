---
name: symphony
description: >-
  Orchestrate rolling-frontier merge trains on Taskalisk `issue-dag/2` DAGs
  using `git-symphony` (`refs/symphony/*` guarded by `git-locks`). Use when
  launching a merge train concert, resuming or adopting an in-progress train,
  or acting as a Worker, Train Conductor, or DAG Dispatcher.
---

# Symphony

`git symphony` runs rolling-frontier merge trains over Taskalisk `issue-dag/2`
DAGs. Every state transition stores JSON in commit-backed Git refs under
`refs/symphony/*` with `git update-ref` compare-and-swap (CAS), serialized by
`git-locks` (`GIT_LOCKS_STORE=self`).

## Invariants

- **Ref layout:**
  - Repo-wide shared claims: `refs/symphony/claims/<issue_num>` (prevents two
    concerts or clones from double-claiming one issue).
  - Per-concert isolated state: `refs/symphony/concerts/<concert_id>/{dag,state,discoveries}`.
  - Per-concert branches: `train/<concert_id>/<slug>` and
    `symphony/<concert_id>/issue-<num>`, so concurrent concerts stay disjoint.
- **Admission:** every mutating `git symphony` command acquires its `git-locks`
  keys in `GIT_LOCKS_STORE=self` and bumps `state.epoch` atomically.
- **Main stays clean:** workers merge only onto the concert's active train
  worktree. Only the Train Conductor opens PRs targeting `main`, runs gates,
  and lands trains.
- **Three separated planes:** each agent holds one role at a time — Worker
  (execution), Train Conductor (release), or DAG Dispatcher (graph control).

## Starting, adopting, or resuming a concert

### Fresh concert

```bash
git symphony init --concert <id> --roadmap <owner/repo#N> --worktrees <dir>
```

For offline or pinned runs, pass `--dag-file <path/to/dag.json>` instead of
`--roadmap`. Pass `--remote origin` to enable cross-clone atomic CAS on claims.

### Adopt an in-progress train branch

When a train branch (such as `train/b`) already has boarded work:

```bash
git symphony init --concert <id> --dag-file <dag.json> \
  --adopt-train train/b --boarded 39,40,41,42,43,44,51,52,53 --json
```

`init` attaches the existing `train/b` branch without resetting it, populates
`merged_tasks` and `train_issues`, and immediately computes the remaining
rolling frontier.

### Resume an in-progress concert

After a restart, context compaction, or wiped worktrees:

```bash
git symphony resume --concert <id> --json
```

`resume` re-attaches missing `active_train` and `in_flight_trains` worktrees
without clobbering existing checkouts, audits every active claim for missing
worktrees (`orphaned: true`), and prints open discoveries, parked tasks, and
the ready frontier.

To recover an orphaned claim while keeping the crashed worker's task branch:

```bash
git symphony reclaim --concert <id> --issue <N> --reason "orphaned after crash" --json
```

The next `claim-next` re-attaches that preserved branch (`resumed_branch: true`).

---

## Role 1: Worker (execution plane)

Own only task implementation and boarding onto `active_train`. Leave DAG edits,
PR creation, and `main` merges to the other roles.

1. **Claim the top ready task:**
   ```bash
   git symphony claim-next --concert <id> --holder <worker_id> --json
   ```
   Exit `1` means the rolling frontier is currently empty; stop or wait for
   the next epoch.
2. **Implement RED → GREEN inside the claimed worktree:**
   - Work strictly inside the returned `worktree` on `branch`.
   - Write a failing test observing the contract, implement the fix/feature,
     and run focused checks until green.
   - Commit verified changes cleanly on `branch`.
3. **Board onto the active train:**
   ```bash
   git symphony merge-to-train --concert <id> --issue <N> --branch <branch> --json
   ```
   - On merge conflict (`exit 1`), `merge-to-train` aborts cleanly leaving the
     train worktree untouched. Merge `active_train.branch` into `<branch>`,
     resolve conflicts, re-verify tests, and retry `merge-to-train`.
   - On success, read `newly_unlocked` and `train_ready_to_depart`. Notify the
     Train Conductor when `train_ready_to_depart` is `true`, then loop to Step 1.
4. **Park immediately on any blocker or DAG defect:**
   ```bash
   git symphony park --concert <id> --issue <N> \
     --kind <failed|missing-edge|new-task|blocked> \
     --reason "<concise factual cause>" [--evidence <file>] --json
   ```
   `park` preserves the branch, enqueues a durable ticket in `discoveries`, and
   releases the claim so you immediately loop to Step 1.

**Worker completion criterion:** every claimed task is either boarded onto
`active_train` with green checks (`merge-to-train` exited `0`) or parked with a
durable discovery ticket (`park` exited `0`), and no claim ref remains orphaned.

---

## Role 2: Train Conductor (release plane)

Own train stacking, local gates, PR lifecycle, review, `main` merge, and
ejection. Never edit issue DAG frontmatter directly; file a discovery ticket
instead.

1. **Flip to a stacked next train before departure:**
   ```bash
   git symphony flip-train --concert <id> [--next <slug>] --json
   ```
   Workers keep boarding onto the new `active_train` while the departing train
   moves to `in_flight_trains`.
2. **Gate locally in the departing train worktree:**
   - Run the repository's full required checks locally so the push passes on
     the first try.
   - If a specific boarded issue breaks the train, eject it cleanly:
     ```bash
     git symphony eject --concert <id> --train <slug> --issue <N> \
       --merge-sha <sha> --reason "<failure>" --json
     ```
     Inspect `impacted_merged` and `impacted_claimed` from the output; eject or
     re-verify any dependent tasks before departing.
3. **Open and land the train PR:**
   - Push the departing train branch and open one PR targeting `main` listing
     `Closes <owner/repo#N>` for every boarded issue in `train_issues[<slug>]`.
   - Run a fresh-context review (`baker-street` or authorized reviewer).
   - Wait for CI/bot checks with event-driven waits (`gh-wait` / `gh event listen`)
     — never poll check status in a loop.
   - Fix any PR review findings RED → GREEN on the departing train branch.
   - Verify `taskalisk gate` passes and human merge authorization holds, then
     merge to `main` with `--merge` (preserving merge-commit history).
4. **Record landing and forward-merge:**
   ```bash
   git symphony mark-landed --concert <id> --train <slug> --json
   ```
   Fetch `origin/main` and forward-merge `origin/main` into the next stacked
   train worktree so it stays current.

**Conductor completion criterion:** the departing train PR is merged to `main`,
`mark-landed` succeeded, `origin/main` is forward-merged into the active train,
and any ejected task has its discovery ticket and impacted dependents accounted
for.

---

## Role 3: DAG Dispatcher (control plane)

Own the Taskalisk graph and the durable `discoveries` FIFO queue. Never commit
code to train or task branches.

1. **Drain open discoveries in FIFO order:**
   ```bash
   git symphony discoveries --concert <id> --status open --json
   ```
2. **Verify evidence and update the Taskalisk graph:**
   - Inspect each ticket's `kind`, `reason`, `evidence`, and preserved `branch`.
   - Follow Taskalisk *Propose, then apply* for any `taskalisk edit`
     (`--add-edge` / `--remove-edge`) or new task issue creation.
3. **Refresh the concert DAG and resolve tickets:**
   ```bash
   git symphony refresh-dag --concert <id> [--roadmap <ref> | --dag-file <path>] --json
   git symphony discovery-resolve --concert <id> --id <D-NNN> --resolution "<what changed>" --json
   ```
4. **Unpark unblocked tasks:**
   ```bash
   git symphony unpark --concert <id> --issue <N> --reason "<resolution>" --json
   ```
   Workers pick up the unparked task on the next `claim-next` and resume its
   preserved branch automatically.

**Dispatcher completion criterion:** every open discovery ticket is either
resolved (`discovery-resolve` exited `0`) after `refresh-dag` + `unpark` (when
applicable) or explicitly deferred with recorded evidence awaiting human
approval.

---

## Multi-clone sync and teardown

- Sync concert refs and claims atomically against a remote:
  ```bash
  git symphony sync --concert <id> --remote origin --json
  ```
- Prune finished worktrees, concert-owned branches, and concert refs once all
  trains have landed and zero claims remain:
  ```bash
  git symphony cleanup --concert <id>
  ```
