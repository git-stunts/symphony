---
title: git-symphony
summary: Reference and quick-start guide for running git-locks-guarded rolling-frontier merge trains over Taskalisk issue-dag/2 DAGs.
type: reference
created: 2026-12-28T00:00:00-08:00
updated: 2026-12-28T05:55:00-08:00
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
    C["Train Conductor (Release)"] -->|"flip-train / mark-landed / eject"| L
    D["DAG Dispatcher (Control)"] -->|"discoveries / refresh-dag / unpark"| L
    L -->|"atomic CAS git update-ref"| CL["refs/symphony/claims/<N>"]
    L -->|"atomic CAS git update-ref"| CS["refs/symphony/concerts/<id>/{dag,state,discoveries}"]
```

_Figure 1. Plane separation and ref storage in `git-symphony`. All three roles serialize mutations through `git-locks` and commit-backed CAS updates._

Table 2 maps each storage layer to the concurrency invariant it enforces.

| Layer | Ref or branch pattern | Invariant enforced |
| --- | --- | --- |
| Repo-wide claims | `refs/symphony/claims/<issue_num>` | Prevents concurrent concerts (and separate clones via `--remote` `--force-with-lease` CAS) from double-claiming an issue. |
| Concert state | `refs/symphony/concerts/<concert_id>/{dag,state,discoveries}` | Isolates independent concerts running on disjoint subgraphs inside one repository. |
| Concert branches | `train/<concert_id>/<slug>` and `symphony/<concert_id>/issue-<num>` | Keeps train and task branches collision-free across concurrent concerts. |
| Audit trail | Commit-backed `payload.json` blobs | Preserves `git log` history for every state transition and transports cleanly with standard `git push` and `git fetch`. |

_Table 2. Git ref and branch isolation guarantees. Splitting claims from concert namespaces prevents cross-concert collisions while allowing shared claim locks._

Keeping all coordination state in Git refs avoids external databases and allows full recovery after restarts.

## Quick start

Run the illustrative sequence in Listing 2 inside a Git repository that already has a compiled Taskalisk `dag.json`. Set `DAG_FILE` to your compiled DAG path and `WT_DIR` to a scratch directory outside the checkout before executing.

```bash
CONCERT_ID="example-concert"
DAG_FILE="${DAG_FILE:?set DAG_FILE to a compiled dag.json path}"
WT_DIR="${WT_DIR:?set WT_DIR to a writable worktree parent directory}"

git symphony init --concert "$CONCERT_ID" --dag-file "$DAG_FILE" --worktrees "$WT_DIR"
git symphony frontier --concert "$CONCERT_ID"
git symphony claim-next --concert "$CONCERT_ID" --holder worker-1 --json
```

_Listing 2. Illustrative concert initialization and task claim. The fail-loud variable guards ensure `init` never runs with empty paths._

After committing verified work inside the returned task worktree, board the branch onto the active train and advance the train lifecycle as shown in the illustrative commands in Listing 3.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony merge-to-train --concert "$CONCERT_ID" --issue 1 --branch "symphony/${CONCERT_ID}/issue-1" --json
git symphony flip-train --concert "$CONCERT_ID" --json
git symphony mark-landed --concert "$CONCERT_ID" --train a --json
git symphony status --concert "$CONCERT_ID" --json
```

_Listing 3. Illustrative boarding, stacking, and landing sequence. Boarding immediately unlocks downstream tasks on the active train while the prior train rides through CI._

Run `git symphony status --concert "$CONCERT_ID" --json` after each transition to inspect active trains, claims, and open discoveries.

### Adopt an in-progress train branch

Start a concert on top of an existing train branch without resetting it by passing `--adopt-train` and `--boarded`, as shown in the illustrative command in Listing 4.

```bash
DAG_FILE="${DAG_FILE:?set DAG_FILE to a compiled dag.json path}"

git symphony init --concert example-adopt --dag-file "$DAG_FILE" \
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

Every `git symphony` subcommand maps to one role and operates atomically under `git-locks`, as summarized in Table 3.

| Command | Role | Purpose |
| --- | --- | --- |
| `init` | Setup | Initialize concert refs and initial train (`--adopt-train`, `--boarded`, `--dag-file`, `--roadmap`, `--remote`). |
| `status` | All | Inspect concert state, active/in-flight/landed trains, claims, discoveries, and frontier. |
| `frontier` | All | Compute the ranked rolling frontier across active concerts. |
| `resume` | All | Reconcile missing train worktrees, audit orphaned claims, and display the ready frontier. |
| `claim-next` | Worker | Atomically claim the top frontier task under `git-locks` and create or resume its task worktree. |
| `merge-to-train` | Worker | Merge `--no-ff` onto the active train (running `git merge --abort` cleanly on conflict) and unlock downstream tasks. |
| `park` / `unpark` | Worker / Dispatcher | Park a blocked task while keeping its branch and filing a discovery ticket; unpark once resolved. |
| `reclaim` | Recovery | Release an orphaned claim while preserving its task branch (alias: `unclaim`). |
| `flip-train` | Conductor | Stack the next train off the active train and move the departing train to `in_flight_trains`. |
| `mark-landed` | Conductor | Record a train merged to `main`. |
| `eject` | Conductor | Revert `-m 1` a boarded merge, park the issue, file a discovery, and list impacted downstream tasks. |
| `discoveries` / `discovery-add` / `discovery-resolve` | Dispatcher | Read, append, and resolve durable FIFO discovery tickets (alias: `discovery-ack`). |
| `refresh-dag` | Dispatcher | Atomically swap the `dag` ref and bump `epoch`. |
| `sync` | Multi-clone | Atomically pull and push `refs/symphony/*` with `--force-with-lease` CAS. |
| `cleanup` | Teardown | Remove managed worktrees, concert-owned branches, and concert refs. |

_Table 3. Complete `git symphony` subcommand reference. Mutating subcommands serialize through `git-locks` and emit machine-readable JSON when passed `--json`._

Pass `--help` to any subcommand to inspect its exact flags and defaults.

### Teardown with `cleanup`

> [!WARNING]
> `git symphony cleanup` permanently deletes the concert's managed worktrees, concert-owned `train/<id>/*` and `symphony/<id>/*` branches, and `refs/symphony/concerts/<id>/*` refs. It refuses with exit `1` while any claim remains active. Inspect `git symphony status --concert "$CONCERT_ID" --json` first to confirm all trains are landed and zero claims or uncommitted edits remain, and back up any branch you still need before running cleanup.

Run the illustrative teardown and verification commands in Listing 7 only after every train has landed on `main`.

```bash
CONCERT_ID="${CONCERT_ID:?set CONCERT_ID first}"

git symphony status --concert "$CONCERT_ID" --json
git symphony cleanup --concert "$CONCERT_ID"
```

_Listing 7. Illustrative pre-check and teardown for a finished concert. Confirming zero active claims and zero in-flight trains prevents losing unlanded work._

After cleanup finishes, `git worktree list` and `git for-each-ref "refs/symphony/concerts/${CONCERT_ID}"` return no entries for that concert.

### Exit codes

`git symphony` distinguishes domain refusals from usage or environment failures using the three exit codes in Table 4.

| Exit code | Meaning | Typical causes |
| --- | --- | --- |
| `0` | Success | Command completed and updated refs cleanly. |
| `1` | Domain refusal | Empty frontier, merge conflict aborted cleanly, active claims blocking `cleanup`, CAS rejection, or missing concert. |
| `2` | Usage or environment error | Invalid flags, missing dependency (`git`, `jq`, `git-locks`, `taskalisk`), or unsupported Bash version. |

_Table 4. Process exit codes for `git-symphony`. Callers can distinguish retryable domain refusals (`1`) from broken setups (`2`)._

Check exit status before parsing stdout in automated worker loops.

## Testing

All lint and test suites run inside a hermetic, copy-in, offline Docker container (`--network=none`, read-only rootfs, zero host bind mounts, zero git remotes) enforced by [`@git-stunts/docker-guard`](https://github.com/git-stunts/docker-guard). Run the runnable Make targets in Listing 8 from the repository root with Docker running.

```bash
make lint
make test
make test-repeat
```

_Listing 8. Runnable Docker-guarded verification targets. `make lint` runs `bash -n` and `shellcheck --severity=style --check-sourced`; `make test` runs boundary, core, and multi-concert CAS suites; `make test-repeat` executes three consecutive determinism passes._

Running `make test-container` directly on the host fails closed with `HOST EXECUTION PROHIBITED` (exit `2`), confirming the container guard stays active.

## License

`git-symphony` is licensed under [Apache 2.0](LICENSE). Attribution notices are listed in [NOTICE](NOTICE).
