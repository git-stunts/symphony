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
  remote_claim=$(git -C "$bare" show-ref --verify --hash refs/symphony/claims/example/demo/1)
  [[ -n $remote_claim ]] || fail_assert "bare remote missing refs/symphony/claims/example/demo/1"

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
  if git -C "$bare" show-ref --verify --quiet refs/symphony/claims/example/demo/1; then
    remote_has_claim="true"
  fi
  assert_eq "false" "$remote_has_claim" "remote claim #1 removed after merge-to-train"
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_two_concurrent_concerts_never_double_claim_and_trains_never_collide
run_test test_remote_sync_and_cross_clone_cas_prevent_double_claim

finish_suite "test_multi_concert.sh"
