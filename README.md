# git-symphony

Git-native, [`git-locks`](https://github.com/git-stunts/locks)-guarded rolling-frontier merge train orchestrator for Taskalisk `issue-dag/2` DAGs.

Multiple parallel workers claim unlocked frontier tasks, merge verified branches onto a stacked train branch, and immediately unlock downstream tasks — without touching `main` or double-claiming across concurrent concerts or clones.

## Prerequisites

- **Bash >= 5.2** (on macOS, install Homebrew Bash and put `/opt/homebrew/bin` on `PATH`; macOS `/bin/bash` 3.2 is unsupported)
- **Git 2.31+**
- **`jq`**
- **[`git-locks`](https://github.com/git-stunts/locks)** on `PATH` (required; `git-symphony` fails closed with exit `2` if missing)
- **`taskalisk`** on `PATH` for live `init` and `refresh-dag` (optional when passing `--dag-file <path>`)

## Install

```bash
make install                       # installs bin/git-symphony, bin/symphony, and lib/symphony into ~/.local
export PATH="$HOME/.local/bin:$PATH"
git symphony --version
```

Use `make install PREFIX=/your/prefix` for another location.

### Install the agent skill

Copy or link [`skills/symphony/SKILL.md`](skills/symphony/SKILL.md) into your agent's skills directory (for example, `~/.agents/skills/symphony/SKILL.md` when managed with `sync-agents`).

## Architecture

```mermaid
flowchart LR
    W["Workers (Execution)"] -->|"claim-next / merge-to-train / park"| L["git-locks (GIT_LOCKS_STORE=self)"]
    C["Train Conductor (Release)"] -->|"flip-train / mark-landed / eject"| L
    D["DAG Dispatcher (Control)"] -->|"discoveries / refresh-dag / unpark"| L
    L -->|"atomic CAS git update-ref"| CL["refs/symphony/claims/<N>"]
    L -->|"atomic CAS git update-ref"| CS["refs/symphony/concerts/<id>/{dag,state,discoveries}"]
```

- **Shared repo-wide claims (`refs/symphony/claims/<issue_num>`):** prevents concurrent concerts (and clones via `--remote <name>` atomic `--force-with-lease` CAS) from ever double-claiming an issue.
- **Isolated concert namespaces (`refs/symphony/concerts/<concert_id>/{dag,state,discoveries}`):** allows multiple symphonies to run in one repository on disjoint subgraphs without branch or worktree collisions (`train/<concert_id>/<slug>` and `symphony/<concert_id>/issue-<num>`).
- **Commit-backed JSON refs:** every ref points to a Git commit containing `payload.json`, preserving a full `git log` audit trail and working cleanly with standard `git push` / `git fetch`.

## Quick start

Run these commands inside a Git repository with a compiled Taskalisk `dag.json`:

```bash
CONCERT_ID=demo
DAG_FILE=/path/to/dag.json
WT_DIR=/tmp/demo-worktrees

git symphony init --concert "$CONCERT_ID" --dag-file "$DAG_FILE" --worktrees "$WT_DIR"
git symphony frontier --concert "$CONCERT_ID"
git symphony claim-next --concert "$CONCERT_ID" --holder worker-1 --json
```

After committing verified work inside the returned worktree:

```bash
git symphony merge-to-train --concert "$CONCERT_ID" --issue 1 --branch "symphony/${CONCERT_ID}/issue-1" --json
git symphony flip-train --concert "$CONCERT_ID" --json
git symphony mark-landed --concert "$CONCERT_ID" --train a --json
git symphony status --concert "$CONCERT_ID" --json
```

### Adopt an in-progress train branch

Start a concert on top of an existing train branch without resetting it:

```bash
git symphony init --concert train-b-concert --dag-file "$DAG_FILE" \
  --adopt-train train/b --boarded 39,40,41,42,43,44,51,52,53 --json
```

`init` adopts `train/b`, records the pre-boarded issues in `merged_tasks` and `train_issues`, and immediately unlocks downstream tasks whose prerequisites are satisfied.

### Resume after a restart or crashed worker

```bash
git symphony resume --concert "$CONCERT_ID" --json
```

`resume` re-attaches missing train worktrees without clobbering uncommitted changes and flags any claims whose worktree disappeared as `orphaned: true`. Recover an orphaned claim while keeping the worker's task branch:

```bash
git symphony reclaim --concert "$CONCERT_ID" --issue 1 --reason "worker crashed" --json
```

The next `claim-next` automatically re-attaches the preserved branch.

## Commands

| Command | Role | Purpose |
| --- | --- | --- |
| `init` | Setup | Initialize concert refs and initial train (`--adopt-train`, `--boarded`, `--dag-file`, `--roadmap`, `--remote`) |
| `status` | All | Inspect concert state, active/in-flight/landed trains, claims, discoveries, and frontier |
| `frontier` | All | Compute ranked rolling frontier across active concerts |
| `resume` | All | Reconcile missing train worktrees, audit orphaned claims, and show ready frontier |
| `claim-next` | Worker | Atomically claim top frontier task under `git-locks` and create/resume task worktree |
| `merge-to-train` | Worker | Merge `--no-ff` onto active train (clean `git merge --abort` on conflict), unlock downstream |
| `park` / `unpark` | Worker / Dispatcher | Park blocked task keeping branch + enqueue discovery ticket; unpark once resolved |
| `reclaim` | Recovery | Release an orphaned claim while preserving its task branch (alias: `unclaim`) |
| `flip-train` | Conductor | Stack next train off active train; move prior train to `in_flight_trains` |
| `mark-landed` | Conductor | Record a train merged to `main` |
| `eject` | Conductor | Revert `-m 1` a boarded merge, park issue, file discovery, and list impacted downstream tasks |
| `discoveries` / `discovery-add` / `discovery-resolve` | Dispatcher | Read, append, and resolve durable FIFO discovery tickets (alias: `discovery-ack`) |
| `refresh-dag` | Dispatcher | Atomically swap `dag` ref and bump `epoch` |
| `sync` | Multi-clone | Atomically pull/push `refs/symphony/*` with `--force-with-lease` CAS |
| `cleanup` | Teardown | Remove managed worktrees, concert-owned branches, and concert refs |

### Exit codes

- `0`: success.
- `1`: domain refusal (empty frontier, merge conflict aborted cleanly, active claims blocking cleanup, CAS rejection, missing concert).
- `2`: usage error, missing dependency (`git`, `jq`, `git-locks`, `taskalisk`), or unsupported Bash version.

## Testing

All tests and lint checks run inside a hermetic, copy-in, offline Docker container (`--network=none`, read-only rootfs, zero host bind mounts, zero git remotes) enforced by [`@git-stunts/docker-guard`](https://github.com/git-stunts/docker-guard):

```bash
make lint        # bash -n + shellcheck --severity=style --check-sourced inside Docker
make test        # docker-boundary + core + multi-concert/CAS tests inside Docker
make test-repeat # 3x determinism repeat inside Docker
```

Running `make test-container` directly on the host fails closed with `HOST EXECUTION PROHIBITED`.

## License

[Apache 2.0](LICENSE). See [NOTICE](NOTICE).
