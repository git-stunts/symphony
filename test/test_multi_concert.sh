#!/usr/bin/env bash
# Multi-concert collision prevention and remote atomic CAS sync tests.
# Runs strictly inside the isolated Docker container (local bare repos only).
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

test_two_concurrent_concerts_never_double_claim_and_trains_never_collide() {
  local tmp repo wt dag plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert concert-1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null
    "$SYMPHONY_BIN" init --concert concert-2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    assert_ref_exists "refs/heads/train/concert-1/a" "true" "concert-1 train ref exists"
    assert_ref_exists "refs/heads/train/concert-2/a" "true" "concert-2 train ref exists"
    local distinct_wts="false"
    if [[ -d "${wt}/concert-1/train-a" && -d "${wt}/concert-2/train-a" ]]; then
      distinct_wts="true"
    fi
    assert_eq "true" "$distinct_wts" "distinct train worktrees"

    # Launch two concurrent claim-next workers across concert-1 and concert-2 simultaneously.
    local out1="${tmp}/c1.json" out2="${tmp}/c2.json"
    local pid1 pid2 rc1=0 rc2=0
    "$SYMPHONY_BIN" claim-next --concert concert-1 --holder worker-c1 --json >"$out1" &
    pid1=$!
    "$SYMPHONY_BIN" claim-next --concert concert-2 --holder worker-c2 --json >"$out2" &
    pid2=$!
    if wait "$pid1"; then rc1=0; else rc1=$?; fi
    if wait "$pid2"; then rc2=0; else rc2=$?; fi
    assert_eq "0" "$rc1" "concert-1 concurrent claim succeeded"
    assert_eq "0" "$rc2" "concert-2 concurrent claim succeeded"

    local issue1 issue2
    issue1=$(jq -r '.issue' "$out1")
    issue2=$(jq -r '.issue' "$out2")
    if [[ $issue1 == "$issue2" ]]; then
      fail_assert "DOUBLE CLAIM DETECTED across concert-1 and concert-2: both claimed ${issue1}"
    fi
    local sorted_lines sorted_pair
    sorted_lines=$(printf '%s\n%s\n' "$issue1" "$issue2" | sort)
    sorted_pair=$(paste -sd, - <<<"$sorted_lines")
    assert_eq "example/demo#1,example/demo#3" "$sorted_pair" "two concerts claimed disjoint frontier tasks"

    local rc3=0
    if "$SYMPHONY_BIN" claim-next --concert concert-1 --holder worker-c1b >/dev/null 2>&1; then
      rc3=0
    else
      rc3=$?
    fi
    assert_eq "1" "$rc3" "frontier empty when both Wave 0 tasks claimed across concerts"

    local doctor_out
    doctor_out=$(GIT_LOCKS_STORE=self git-locks doctor)
    assert_jq_eq "$doctor_out" '.healthy' "true" "git-locks doctor healthy after concurrent multi-concert claims"
  )
}

test_remote_sync_and_cross_clone_cas_prevent_double_claim() {
  local tmp bare clone_a clone_b wt_a wt_b dag plan
  tmp=$(make_temp_dir)
  bare="${tmp}/origin.git"
  clone_a="${tmp}/clone-a"
  clone_b="${tmp}/clone-b"
  wt_a="${tmp}/wt-a"
  wt_b="${tmp}/wt-b"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"

  git init -q --bare "$bare"
  setup_repo "$clone_a"
  git -C "$clone_a" remote add origin "$bare"
  git -C "$clone_a" push -q -u origin main
  git clone -q "$bare" "$clone_b"
  git -C "$clone_b" config user.name "symphony-b"
  git -C "$clone_b" config user.email "symphony-b@example.invalid"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  (
    cd -- "$clone_a"
    "$SYMPHONY_BIN" init --concert shared1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt_a" --remote origin >/dev/null
    local push_out
    push_out=$("$SYMPHONY_BIN" sync --concert shared1 --remote origin --direction push --json)
    assert_jq_eq "$push_out" '.pushed | length' "3" "pushed dag, discoveries, state refs"
  )

  (
    cd -- "$clone_b"
    local pull_out
    pull_out=$("$SYMPHONY_BIN" sync --concert shared1 --remote origin --direction pull --json)
    assert_jq_eq "$pull_out" '.pulled | length' "3" "clone-b pulled 3 concert refs"
    "$SYMPHONY_BIN" init --concert shared2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt_b" --remote origin >/dev/null
  )

  local claim_a
  claim_a=$(cd -- "$clone_a" && "$SYMPHONY_BIN" claim-next --concert shared1 --holder clone-a --remote origin --json)
  assert_jq_eq "$claim_a" '.issue' "example/demo#1" "clone-a claimed #1"

  local remote_claim
  remote_claim=$(git -C "$bare" show-ref --verify --hash refs/symphony/claims/q/example/demo/1)
  [[ -n $remote_claim ]] || fail_assert "bare remote missing refs/symphony/claims/q/example/demo/1"

  local claim_b
  claim_b=$(cd -- "$clone_b" && "$SYMPHONY_BIN" claim-next --concert shared2 --holder clone-b --remote origin --json)
  assert_jq_eq "$claim_b" '.issue' "example/demo#3" "clone-b skipped remotely claimed #1 and claimed #3"

  local wt_a1 br_a1
  wt_a1=$(jq -r '.worktree' <<<"$claim_a")
  br_a1=$(jq -r '.branch' <<<"$claim_a")
  commit_file_in_wt "$wt_a1" "from-a.txt" "api done" "implement #1 in clone-a"
  (
    cd -- "$clone_a"
    "$SYMPHONY_BIN" merge-to-train --concert shared1 --issue 1 --branch "$br_a1" --remote origin >/dev/null
    "$SYMPHONY_BIN" sync --concert shared1 --remote origin --direction push >/dev/null
  )
  local remote_has_claim="false"
  if git -C "$bare" show-ref --verify --quiet refs/symphony/claims/q/example/demo/1; then
    remote_has_claim="true"
  fi
  assert_eq "false" "$remote_has_claim" "remote claim #1 removed after merge-to-train"
}

test_remote_concurrent_resource_admission_and_mirror_pruning() {
  local tmp bare clone_a clone_b wt_a wt_b dag plan
  tmp=$(make_temp_dir)
  bare="${tmp}/origin.git"
  clone_a="${tmp}/clone-a"
  clone_b="${tmp}/clone-b"
  wt_a="${tmp}/wt-a"
  wt_b="${tmp}/wt-b"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"

  git init --bare --quiet "$bare"
  setup_repo "$clone_a"
  git -C "$clone_a" remote add origin "$bare"
  git -C "$clone_a" push --quiet -u origin main
  git clone --quiet "$bare" "$clone_b"
  git -C "$clone_b" config user.name "Symphony Test"
  git -C "$clone_b" config user.email "symphony-test@example.invalid"

  cat >"$dag" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "abababababababababababababababababababababababababababababababab",
  "source": { "repository": "example/gpu", "roots": [] },
  "nodes": [
    { "id": "example/gpu#1", "title": "GPU job 1", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/gpu#2", "title": "GPU job 2", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["example/gpu#1", "example/gpu#2"],
  "critical_path": ["example/gpu#1"]
}
EOF
  cat >"$plan" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01REMADM000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"abababababababababababababababababababababababababababababababab"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01REMADM000000000000000001","rank":1,"wave":0,"id":"example/gpu#1","title":"GPU job 1","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01REMADM000000000000000001","rank":2,"wave":0,"id":"example/gpu#2","title":"GPU job 2","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000003,"seq":4,"run":"01REMADM000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  (
    cd -- "$clone_a"
    "$SYMPHONY_BIN" init --concert rgpu1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt_a" --remote origin >/dev/null
  )
  # Flip rank order in clone_b so the two clones target DIFFERENT issues (#1 vs #2)
  # that share the same exclusive hold (device/gpu) — proving remote admission CAS serializes them!
  local dag_b="${tmp}/dag-b.json"
  jq '.nodes |= map(if .id == "example/gpu#1" then .rank = 2 else .rank = 1 end)' "$dag" >"$dag_b"
  (
    cd -- "$clone_b"
    "$SYMPHONY_BIN" init --concert rgpu2 --dag-file "$dag_b" --plan-file "$plan" --worktrees "$wt_b" --remote origin >/dev/null
  )

  local oa="${tmp}/ca.json" ob="${tmp}/cb.json" pa pb ra=0 rb=0
  (cd -- "$clone_a" && "$SYMPHONY_BIN" claim-next --concert rgpu1 --holder ca --remote origin --json >"$oa" 2>/dev/null) &
  pa=$!
  (cd -- "$clone_b" && "$SYMPHONY_BIN" claim-next --concert rgpu2 --holder cb --remote origin --json >"$ob" 2>/dev/null) &
  pb=$!
  if wait "$pa"; then ra=0; else ra=$?; fi
  if wait "$pb"; then rb=0; else rb=$?; fi

  local wins=$(( (ra == 0 ? 1 : 0) + (rb == 0 ? 1 : 0) ))
  assert_eq "1" "$wins" "exactly one clone acquires exclusive device/gpu across remote CAS"

  local bare_claims
  bare_claims=$(git -C "$bare" for-each-ref --format='%(refname)' 'refs/symphony/claims/' | wc -l | tr -d ' ')
  assert_eq "1" "$bare_claims" "bare remote holds exactly one claim ref"

  # Winner fetches claims (populating its own remote mirror refs/symphony/remote/origin/claims/...)
  # and then boards its task: post-merge mirror pruning MUST immediately unlock the peer task!
  local win_clone win_concert win_json win_issue win_wt win_br peer_issue
  if ((ra == 0)); then
    win_clone=$clone_a
    win_concert="rgpu1"
    win_json=$(cat -- "$oa")
  else
    win_clone=$clone_b
    win_concert="rgpu2"
    win_json=$(cat -- "$ob")
  fi
  win_issue=$(jq -r '.issue' <<<"$win_json")
  win_wt=$(jq -r '.worktree' <<<"$win_json")
  win_br=$(jq -r '.branch' <<<"$win_json")
  if [[ $win_issue == "example/gpu#1" ]]; then
    peer_issue="example/gpu#2"
  else
    peer_issue="example/gpu#1"
  fi

  commit_file_in_wt "$win_wt" "gpu.txt" "done" "finish ${win_issue}"
  local merge_out
  merge_out=$(
    cd -- "$win_clone"
    git fetch --quiet --prune origin "+refs/symphony/claims/*:refs/symphony/remote/origin/claims/*"
    "$SYMPHONY_BIN" merge-to-train --concert "$win_concert" --issue "$win_issue" --branch "$win_br" --remote origin --json
  )
  assert_jq_eq "$merge_out" '.withheld_count' "0" "stale remote mirror pruned before post-merge frontier"
  assert_jq_eq "$merge_out" '.newly_unlocked | map(.id) | join(",")' "$peer_issue" "peer GPU task immediately unlocked after remote release"
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_two_concurrent_concerts_never_double_claim_and_trains_never_collide
run_test test_remote_sync_and_cross_clone_cas_prevent_double_claim
run_test test_remote_concurrent_resource_admission_and_mirror_pruning

finish_suite "test_multi_concert.sh"
