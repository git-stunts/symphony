#!/usr/bin/env bash
# Docker-guarded regression tests for Issue #16:
# Require current READY review attestation in `git symphony mark-landed`.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

test_issue16_default_review_gate_refuses_missing_non_ready_and_stale_then_passes() {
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
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert rg1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --json)
    assert_jq_eq "$init_out" '.review_policy.enabled' "true" "default review policy enabled"
    assert_jq_eq "$init_out" '.review_policy.required_reviewers | join(",")' "baker-street" "default reviewer baker-street"

    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert rg1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "a.txt" "v1" "task 1"
    "$SYMPHONY_BIN" merge-to-train --concert rg1 --issue 1 --branch "$br1" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert rg1 >/dev/null
    git merge --no-ff -m "land train a" train/rg1/a >/dev/null

    local tip1 state_before state_after err_file err_text rc
    tip1=$(git rev-parse --verify refs/heads/train/rg1/a)
    state_before=$(git rev-parse refs/symphony/concerts/rg1/state)
    err_file="${tmp}/gate.err"

    # 1. Unreviewed train fails closed with exit 1 and zero state mutation.
    rc=0
    if "$SYMPHONY_BIN" mark-landed --concert rg1 --train a >/dev/null 2>"$err_file"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "unreviewed train must exit 1"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "baker-street" "refusal names baker-street"
    state_after=$(git rev-parse refs/symphony/concerts/rg1/state)
    assert_eq "$state_before" "$state_after" "state unchanged on refusal"

    # 2. Non-READY review fails closed with exit 1.
    "$SYMPHONY_BIN" record-review --concert rg1 --train a --reviewer baker-street --verdict CHANGES_REQUIRED --sha "$tip1" >/dev/null
    rc=0
    if "$SYMPHONY_BIN" mark-landed --concert rg1 --train a >/dev/null 2>"$err_file"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "CHANGES_REQUIRED review must exit 1"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "CHANGES_REQUIRED" "refusal reports verdict"

    # 3. READY on tip1 becomes stale after pushing another commit onto train a.
    "$SYMPHONY_BIN" record-review --concert rg1 --train a --reviewer baker-street --verdict READY --sha "$tip1" >/dev/null
    local train_a_wt="${wt}/rg1/train-a"
    commit_file_in_wt "$train_a_wt" "late.txt" "v2" "post-review commit"
    git merge --no-ff -m "land late commit" train/rg1/a >/dev/null
    local tip2
    tip2=$(git rev-parse --verify refs/heads/train/rg1/a)
    rc=0
    if "$SYMPHONY_BIN" mark-landed --concert rg1 --train a >/dev/null 2>"$err_file"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "stale READY review must exit 1"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "stale" "refusal reports stale attestation"

    # 4. Recording READY on tip2 allows mark-landed to exit 0.
    "$SYMPHONY_BIN" record-review --concert rg1 --train a --reviewer baker-street --verdict READY --sha "$tip2" >/dev/null
    local land_out
    land_out=$("$SYMPHONY_BIN" mark-landed --concert rg1 --train a --json)
    assert_jq_eq "$land_out" '.train' "a" "mark-landed succeeds with current READY attestation"
  )
}

test_issue16_no_review_gate_and_multiple_required_reviewers() {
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
    local init_off
    init_off=$("$SYMPHONY_BIN" init --concert rgoff --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --no-review-gate --json)
    assert_jq_eq "$init_off" '.review_policy.enabled' "false" "no-review-gate persisted"

    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert rgoff --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "off.txt" "v1" "task 1"
    "$SYMPHONY_BIN" merge-to-train --concert rgoff --issue 1 --branch "$br1" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert rgoff >/dev/null

    # Ancestry from #13 is still enforced even with --no-review-gate.
    local rc=0
    if "$SYMPHONY_BIN" mark-landed --concert rgoff --train a >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "no-review-gate still enforces base-branch ancestry"

    git merge --no-ff -m "land rgoff a" train/rgoff/a >/dev/null
    "$SYMPHONY_BIN" mark-landed --concert rgoff --train a >/dev/null
  )

  # Multiple required reviewers.
  local repo2="${tmp}/repo2" wt2="${tmp}/wt2"
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    "$SYMPHONY_BIN" init --concert rgm --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" \
      --require-review baker-street --require-review codex >/dev/null
    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert rgm --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "m.txt" "v1" "task 1"
    "$SYMPHONY_BIN" merge-to-train --concert rgm --issue 1 --branch "$br1" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert rgm >/dev/null
    git merge --no-ff -m "land rgm a" train/rgm/a >/dev/null

    local tip rc=0
    tip=$(git rev-parse --verify refs/heads/train/rgm/a)
    "$SYMPHONY_BIN" record-review --concert rgm --train a --reviewer baker-street --verdict READY --sha "$tip" >/dev/null
    if "$SYMPHONY_BIN" mark-landed --concert rgm --train a >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "missing second reviewer codex must exit 1"

    "$SYMPHONY_BIN" record-review --concert rgm --train a --reviewer codex --verdict READY --sha "$tip" >/dev/null
    "$SYMPHONY_BIN" mark-landed --concert rgm --train a >/dev/null
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_issue16_default_review_gate_refuses_missing_non_ready_and_stale_then_passes
run_test test_issue16_no_review_gate_and_multiple_required_reviewers

finish_suite "test_mark_landed_review_gate.sh"
