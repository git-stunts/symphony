---
title: git-symphony
summary: Reference and quick-start guide for running git-locks-guarded rolling-frontier merge trains over Taskalisk issue-dag/2 DAGs.
type: reference
created: 2026-12-28T00:00:00-08:00
updated: 2026-12-28T07:40:00-08:00
visibility: public
authors:
  - James Ross
  - Antigravity
---

# git-symphony

`git-symphony` orchestrates rolling-frontier merge trains over Taskalisk `issue-dag/2` DAGs using commit-backed Git refs guarded by [`git-locks`](https://github.com/git-stunts/locks). Multiple parallel workers claim unlocked frontier tasks, merge verified branches onto a stacked train branch, and immediately unlock downstream tasks without touching `main` or double-claiming across concurrent concerts or clones.

## Prerequisites

Install the tools in Table 1 before running `git-symphony` on a repository. Missing required tools fail closed with exit status `2`.

| Tool | Requirement | Notes |
| --- | --- | --- |
| Bash | `>= 5.2` | On macOS, install Homebrew Bash and put `/opt/homebrew/bin` ahead of `/bin` on `PATH`; macOS `/bin/bash` 3.2 is unsupported. |
| Git | `>= 2.31` | Used for worktree management and atomic `git update-ref` compare-and-swap (CAS) mutations. |
| `jq` | Required on `PATH` | Parses and updates commit-backed JSON payloads. |
| [`git-locks`](https://github.com/git-stunts/locks) | Required on `PATH` | Serializes mutating operations via `GIT_LOCKS_STORE=self`; `git-symphony` fails closed with exit `2` if absent. |
| `taskalisk` | Required for `--roadmap` | Compiles live GitHub issues into `dag.json`; optional when passing `--dag-file`. |

_Table 1. Runtime prerequisites for `git-symphony`. Every dependency is checked up front so missing tools fail closed before mutating refs or worktrees._

Once these tools are on `PATH`, you can install the CLI locally with `make install`.

## Install

Install `bin/git-symphony`, `bin/symphony`, and `lib/symphony` into `~/.local` with the runnable commands in Listing 1. Pass `PREFIX=/your/prefix` to target a different directory.

```bash
make install
export PATH="$HOME/.local/bin:$PATH"
git symphony --version
```

_Listing 1. Runnable local installation and version check. Running `git symphony --version` confirms that Git discovers `git-symphony` on `PATH`._

Verify that `git symphony --version` exits `0` before initializing a concert.

### Install the agent skill

Install the companion skill at [`skills/symphony/SKILL.md`](skills/symphony/SKILL.md) so AI agents follow the separated Worker, Train Conductor, and DAG Dispatcher protocols. Copy or link the file into your agent skills directory (for example, `~/.agents/skills/symphony/SKILL.md` when managed with `sync-agents`).

## Architecture

`git-symphony` separates execution, release, and graph control across three independent planes backed by Git refs under `refs/symphony/*`, as shown in Figure 1.

```mermaid
flowchart LR
    W["Workers (Execution)"] -->|"claim-next / merge-to-train / park"| L["git-locks (GIT_LOCKS_STORE=self)"]
    C["Train Conductor (Release)"] -->|"flip-train / mark-landed / eject / reconcile"| L
    D["DAG Dispatcher (Control)"] -->|"discoveries / refresh-dag / unpark"| L
    L -->|"atomic CAS git update-ref"| CL["refs/symphony/claims/<owner>/<repo>/<N>"]
    L -->|"atomic CAS git update-ref"| CS["refs/symphony/concerts/<id>/{dag,state,discoveries}"]
```

_Figure 1. Plane separation and ref storage in `git-symphony`. All three roles serialize mutations through `git-locks` and commit-backed CAS updates._

Table 2 maps each storage layer to the concurrency invariant it enforces.

| Layer | Ref or branch pattern | Invariant enforced |
| --- | --- | --- |
| Repo-wide qualified claims | `refs/symphony/claims/q/<enc_owner>/<enc_repo>/<issue_num>` (with upgrade support for legacy `refs/symphony/claims/<issue_num>`) and shared remote `refs/symphony/admission` | Prevents concurrent concerts and separate clones from double-claiming a qualified issue or violating shared holds/meters across issues; repository names are Git-ref-safe encoded (`_` → `_5f`, `.` → `_2e`) and kept outside the legacy numeric namespace. |
| Concert state | `refs/symphony/concerts/<concert_id>/{dag,state,discoveries}` | Isolates independent concerts and persists `execution_repo`, `sem_capacities`, `ejection_holds`, and Taskalisk admission metadata across `resume` and `sync`. |
| Concert branches and worktrees | `train/<concert_id>/<slug>`, `symphony/<concert_id>/<owner>/<repo>/issue-<num>`, `<wt>/<concert_id>/<owner>--<repo>--issue-<num>` | Keeps train and task branches and worktrees collision-free across concurrent concerts and multi-repository DAGs. |
| Audit trail | Commit-backed `payload.json` blobs | Preserves `git log` history for every state transition and transports cleanly with standard `git push` and `git fetch`. |

_Table 2. Git ref and branch isolation guarantees. Qualified claim keys, execution scope enforcement, and stored resource reservations keep concurrent workers isolated without external databases._

Keeping all coordination state in Git refs avoids external databases and allows full recovery after restarts.

### Execution scope, admission evidence, and ejection holds

Five admission and ledger invariants govern every `claim-next`, `merge-to-train`, and `eject` transition so workers never execute foreign tasks, violate Taskalisk resource limits, record no-op merges, revert the wrong task, or board work built on ejected prerequisites.

| Invariant | Enforcement rule | Required inputs |
| --- | --- | --- |
| Single-repository execution scope | `init` and `refresh-dag` bind the concert to one `execution_repo` (from `--repo`, `dag.source.repository`, or a single inferred repository); foreign-repository nodes remain valid graph prerequisites but never enter the local claimable frontier, and multi-repo DAGs with no declared scope fail closed. Ambiguous bare numeric `--issue` selectors fail closed before mutation; pass `owner/repo#N`. | `--repo <owner/repo>` when a saved DAG spans multiple repositories without `source.repository`. |
| Taskalisk dispatch holds and resource admission | Live `init` and `refresh-dag` ingest `taskalisk.frontier_node`, `taskalisk.node`, `taskalisk.batch`, and `taskalisk.lifecycle_finding` from `taskalisk plan` NDJSON; `claim-next` withholds tasks with `status: blocked` or `withhold_dispatch: true`, enforces exact and subtree-prefix `.holds` conflicts (global for `host/*`, repo-local otherwise) and `.meters` capacities (defaulting unknown semaphores to `1`), and re-evaluates dynamically whenever claims are released. | Automatic on live `--roadmap`; for saved `--dag-file`, pass `--plan-file <plan.jsonl\|receipt.jsonl>` (and repeatable `--sem-capacity <name>=<n>`), or explicitly opt out with `--allow-unadmitted-dag`. |
| Ejection holds and transitive satisfaction | `eject` records durable `ejection_holds` for all impacted merged and concert-owned claimed descendants, blocking downstream unlocks through stale boarded intermediates and refusing `merge-to-train` on held claims while preserving their branch and worktree across `resume`. | Once prerequisites are restored, run `git symphony reconcile --concert <id> --issue <owner/repo#N>` for impacted merged tasks that remained on the train; if a task was itself ejected via `git revert -m 1`, explicitly restore its reverted patch (for example by reverting the eject revert commit or reapplying commits on a fresh branch) and verify the files before re-boarding. |
| Non-empty boarding verification | `merge-to-train` refuses no-op merges (equal tips or task branches that are already ancestors of the train tip) before invoking `git merge`, preserving the train, refs, claim, branch, and any uncommitted edits in the task worktree; after merging, it verifies the new commit has exact parents `(prior train HEAD, task branch tip)`. | Commit real changes on the claimed task branch before calling `merge-to-train`. |
| Verified ejection identity | Under the concert lock and before running `git revert -m 1`, `eject` resolves `--merge-sha` to a full commit ID and verifies that `(concert, train, canonical issue, merge commit)` identify exactly one current boarding entry with a recorded `merge_sha` on that train, rejecting swapped task/SHA pairs, inherited merges from other trains, stale SHAs after reboarding, duplicate ejects, and adopted entries without a recorded `merge_sha`. | Supply the exact `--train` slug, `--issue`, and recorded `--merge-sha` from `train_issues[slug]`; when adopting a pre-boarded train that may need coordinated ejection, pass `--boarded "<issue>=<merge_sha>"`. |

_Table 3. Admission and safety invariants enforced by `git-symphony`. Missing admission evidence or ambiguous selectors fail closed before creating claims or mutating branches._

Pass `--plan-file` alongside `--dag-file` whenever initializing from saved Taskalisk artifacts because `taskalisk.dag` (`dag.json`) alone omits `.holds`, `.meters`, and `taskalisk.lifecycle_finding` dispatch holds.

## Quick start

Run the illustrative sequence in Listing 2 inside a Git repository with a compiled Taskalisk `dag.json` and its matching `plan.jsonl` (or Parley receipt `.jsonl`). Set `DAG_FILE`, `PLAN_FILE`, and `WT_DIR` before executing.

```bash
CONCERT_ID="example-concert"
DAG_FILE="${DAG_FILE:?set DAG_FILE to a compiled dag.json path}"
PLAN_FILE="${PLAN_FILE:?set PLAN_FILE to the matching taskalisk plan NDJSON or receipt path}"
WT_DIR="${WT_DIR:?set WT_DIR to a writable worktree parent directory}"

git symphony init --concert "$CONCERT_ID" --dag-file "$DAG_FILE" --plan-file "$PLAN_FILE" --worktrees "$WT_DIR"
git symphony frontier --concert "$CONCERT_ID"
git symphony claim-next --concert "$CONCERT_ID" --holder worker-1 --json
```

_Listing 2. Illustrative concert initialization and task claim from saved Taskalisk outputs. Passing `--plan-file` supplies `.holds`, `.meters`, and dispatch-hold admission metadata verified against `dag.json`'s `artifact_hash`._

After committing verified work inside the returned task worktree, board the branch onto the active train and advance the train lifecycle as shown in the illustrative commands in Listing 3.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_ID="${ISSUE_ID:?set ISSUE_ID to owner/repo#N}"
TASK_BRANCH="${TASK_BRANCH:?set TASK_BRANCH to the branch returned by claim-next}"

git symphony merge-to-train --concert "$CONCERT_ID" --issue "$ISSUE_ID" --branch "$TASK_BRANCH" --json
git symphony flip-train --concert "$CONCERT_ID" --json
git symphony mark-landed --concert "$CONCERT_ID" --train a --json
git symphony status --concert "$CONCERT_ID" --json
```

_Listing 3. Illustrative boarding, stacking, and landing sequence. Boarding releases the claim's resource reservations and immediately re-evaluates the rolling frontier._

Run `git symphony status --concert "$CONCERT_ID" --json` after each transition to inspect active trains, claims, ejection holds, withheld tasks, and open discoveries.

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

## Commands

Every `git symphony` subcommand maps to one role and operates atomically under `git-locks`, as summarized in Table 4.

| Command | Role | Purpose |
| --- | --- | --- |
| `init` | Setup | Initialize concert refs and initial train (`--roadmap`, `--dag-file`, `--plan-file`, `--repo`, `--sem-capacity`, `--allow-unadmitted-dag`, `--adopt-train`, `--boarded`, `--remote`). |
| `status` | All | Inspect concert state, execution scope, active/in-flight/landed trains, claims, ejection holds, withheld ready tasks, discoveries, and admissible frontier. |
| `frontier` | All | Compute the ranked admissible rolling frontier honoring transitive prerequisites, ejection holds, dispatch holds, and active resource reservations. |
| `resume` | All | Reconcile missing train worktrees, audit orphaned and ejection-held claims, and display the admissible frontier. |
| `claim-next` | Worker | Atomically claim the top admissible frontier task under `git-locks`, reserve its `.holds`/`.meters` in the qualified claim ref, and create or resume its task worktree. Pass `--issue <owner/repo#N\|N>` to claim exactly that task if every admission rule allows it. |
| `merge-to-train` | Worker | Refuse held or prerequisite-invalidated claims without losing work; otherwise merge `--no-ff` onto the active train, release reservations, and re-evaluate the frontier dynamically. |
| `park` / `unpark` | Worker / Dispatcher | Park a blocked task while keeping its branch, releasing its claim/resources, and filing a discovery ticket; unpark once resolved. |
| `reclaim` | Recovery | Release an orphaned claim and its resource reservations while preserving its task branch (alias: `unclaim`). |
| `flip-train` | Conductor | Stack the next train off the active train and move the departing train to `in_flight_trains`. |
| `mark-landed` | Conductor | Record a train merged to `main`. |
| `eject` | Conductor | Revert `-m 1` a boarded merge, park the issue, file a discovery, and place durable `ejection_holds` on all impacted merged and claimed descendants. |
| `reconcile` | Conductor | Clear an ejection hold on an impacted task once every prerequisite is transitively satisfied and hold-free. |
| `discoveries` / `discovery-add` / `discovery-resolve` | Dispatcher | Read, append, and resolve durable FIFO discovery tickets (alias: `discovery-ack`). |
| `refresh-dag` | Dispatcher | Atomically swap the `dag` ref, validate `execution_repo` and plan admission metadata, and bump `epoch`. |
| `sync` | Multi-clone | Atomically pull and push `refs/symphony/*` (including qualified and legacy claim refs) with `--force-with-lease` CAS. |
| `cleanup` | Teardown | Remove managed worktrees, concert-owned branches, and concert refs. |

_Table 4. Complete `git symphony` subcommand reference. Mutating subcommands serialize through `git-locks` and emit machine-readable JSON when passed `--json`._

Pass `--help` to any subcommand to inspect its exact flags and defaults.

You can run `merge-to-train`, `reclaim`, and `cleanup` from any directory of the repository, including the worktree that the command removes. After the command succeeds, change your shell to a directory that still exists before you run another command.

### Claim a specific task

A coordinator can assign one frontier task with `claim-next --issue`, as shown in the illustrative command in Listing 7. The option selects a task; it does not bypass any rule.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"
ISSUE_ID="${ISSUE_ID:?set ISSUE_ID to owner/repo#N}"

git symphony claim-next --concert "$CONCERT_ID" --issue "$ISSUE_ID" --holder worker-1 --json
```

_Listing 7. Illustrative claim of a named task. The success JSON is the same as for `claim-next` without `--issue`._

If the task is not admissible, the command changes no ref, prints every violated rule on stderr, and exits `1`. With `--json` it also prints `{"event": "claim-refused", "issue": ..., "rule": ..., "violations": [{"rule": ..., "detail": ...}]}` on stdout. The values of `rule` are `unknown-issue`, `already-claimed`, `ejection-hold`, `already-boarded`, `parked`, `done`, `opaque`, `untrusted`, `execution-scope`, `prerequisites`, `dispatch-hold`, `holds-conflict`, `meter-capacity`, `claim-contention` (retry), and `not-on-frontier`. An ambiguous bare number exits `2`.

### Teardown with `cleanup`

> [!WARNING]
> `git symphony cleanup` permanently deletes the concert's managed worktrees, concert-owned `train/<id>/*` and `symphony/<id>/*` branches, and `refs/symphony/concerts/<id>/*` refs. It refuses with exit `1` while any claim remains active. Inspect `git symphony status --concert "$CONCERT_ID" --json` first to confirm all trains are landed and zero claims or uncommitted edits remain, and back up any branch you still need before running cleanup.

Run the illustrative teardown and verification commands in Listing 8 only after every train has landed on `main`.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony status --concert "$CONCERT_ID" --json
git symphony cleanup --concert "$CONCERT_ID"
```

_Listing 8. Illustrative pre-check and teardown for a finished concert. Confirming zero active claims and zero in-flight trains prevents losing unlanded work._

After cleanup finishes, `git worktree list` and `git for-each-ref "refs/symphony/concerts/${CONCERT_ID}"` return no entries for that concert.

### Exit codes

`git symphony` distinguishes domain refusals from usage or environment failures using the three exit codes in Table 5.

| Exit code | Meaning | Typical causes |
| --- | --- | --- |
| `0` | Success | Command completed and updated refs cleanly. |
| `1` | Domain refusal | Empty or resource-withheld frontier, missing admission evidence, ejection hold blocking `merge-to-train` or `reconcile`, merge conflict aborted cleanly, active claims blocking `cleanup`, CAS rejection, or missing concert. |
| `2` | Usage or environment error | Invalid flags, ambiguous numeric `--issue` selector, ambiguous multi-repo execution scope, missing dependency (`git`, `jq`, `git-locks`, `taskalisk`), or unsupported Bash version. |

_Table 5. Process exit codes for `git-symphony`. Callers can distinguish retryable domain refusals (`1`) from broken setups or ambiguous selectors (`2`)._

Check exit status before parsing stdout in automated worker loops.

## Testing

All lint and test suites run inside a hermetic, copy-in, offline Docker container (`--network=none`, read-only rootfs, zero host bind mounts, zero git remotes) enforced by [`@git-stunts/docker-guard`](https://github.com/git-stunts/docker-guard). Run the runnable Make targets in Listing 9 from the repository root with Docker running.

```bash
make lint
make test
make test-repeat
```

_Listing 9. Runnable Docker-guarded verification targets. `make lint` runs `bash -n` and `shellcheck --severity=style --check-sourced`; `make test` runs the boundary, core, multi-concert CAS, admission, and claim-selector suites; `make test-repeat` executes three consecutive determinism passes._

Running `make test-container` directly on the host fails closed with `HOST EXECUTION PROHIBITED` (exit `2`), confirming the container guard stays active.

## License

`git-symphony` is licensed under [Apache 2.0](LICENSE). Attribution notices are listed in [NOTICE](NOTICE).
