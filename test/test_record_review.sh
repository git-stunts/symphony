#!/usr/bin/env bash
# Docker-guarded regression tests for Issue #12:
# Commit-SHA-bound review attestations via `git symphony record-review`
# and live `review_current` staleness reporting in `git symphony status`.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

test_record_review_golden_and_staleness_after_new_commit() {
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
    "$SYMPHONY_BIN" init --concert rev1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local train_wt="${wt}/rev1/train-a"
    commit_file_in_wt "$train_wt" "feature.txt" "v1" "work on train a"
    local head1 short_head1
    head1=$(git -C "$train_wt" rev-parse --verify HEAD)
    short_head1=${head1:0:10}

    local r1 r2
    r1=$("$SYMPHONY_BIN" record-review --concert rev1 --train train/rev1/a \
      --reviewer baker-street --verdict CHANGES_REQUIRED --sha "$short_head1" \
      --evidence "receipt://bs-1" --json)
    assert_jq_eq "$r1" '.event' "record-review" "record-review event"
    assert_jq_eq "$r1" '.verdict' "CHANGES_REQUIRED" "first verdict recorded"
    assert_jq_eq "$r1" '.sha' "$head1" "short SHA resolved to full OID"
    assert_jq_eq "$r1" '.evidence' "receipt://bs-1" "evidence recorded"
    assert_jq_eq "$r1" '.epoch' "2" "epoch bumped on first review"

    r2=$("$SYMPHONY_BIN" record-review --concert rev1 --train a \
      --reviewer baker-street --verdict READY --sha "$head1" --json)
    assert_jq_eq "$r2" '.verdict' "READY" "second verdict recorded"
    assert_jq_eq "$r2" '.evidence' "null" "optional evidence defaults to null"
    assert_jq_eq "$r2" '.epoch' "3" "epoch bumped on second review"

    local st_cur
    st_cur=$("$SYMPHONY_BIN" status --concert rev1 --json)
    assert_jq_eq "$st_cur" '.active_train.latest_review.verdict' "READY" "status shows latest READY"
    assert_jq_eq "$st_cur" '.active_train.review_current' "true" "review_current true while HEAD matches"
    assert_jq_eq "$st_cur" '.train_reviews.a | length' "2" "append-only review history preserved"

    # Append a new commit to the train -> status immediately flips review_current to false.
    commit_file_in_wt "$train_wt" "extra.txt" "v2" "post-review commit"
    local st_stale
    st_stale=$("$SYMPHONY_BIN" status --concert rev1 --json)
    assert_jq_eq "$st_stale" '.active_train.review_current' "false" "review_current flips false after new commit"
  )
}

test_record_review_refusals_invalid_verdict_mismatched_sha_landed_and_missing_branch() {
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
    "$SYMPHONY_BIN" init --concert rev2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local train_wt="${wt}/rev2/train-a"
    local main_head train_head state_before
    main_head=$(git rev-parse --verify refs/heads/main)
    commit_file_in_wt "$train_wt" "work.txt" "v1" "train commit"
    train_head=$(git -C "$train_wt" rev-parse --verify HEAD)
    state_before=$(git rev-parse refs/symphony/concerts/rev2/state)

    local rc=0
    if "$SYMPHONY_BIN" record-review --concert rev2 --train a --reviewer baker-street \
      --verdict READY --sha "$main_head" >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "mismatched SHA must exit 1"

    if "$SYMPHONY_BIN" record-review --concert rev2 --train a --reviewer baker-street \
      --verdict APPROVED --sha "$train_head" >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "invalid verdict must exit 1"

    if "$SYMPHONY_BIN" record-review --concert rev2 --train unknown --reviewer baker-street \
      --verdict READY --sha "$train_head" >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "unknown train must exit 1"

    local state_after
    state_after=$(git rev-parse refs/symphony/concerts/rev2/state)
    assert_eq "$state_before" "$state_after" "refusals must not mutate concert state"

    # Board one issue so train a is non-empty for flip-train (#11), flip a -> b,
    # merge train/rev2/a to main for mark-landed (#13), then remove train a branch ref.
    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert rev2 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "boarded.txt" "boarded" "implement #1"
    "$SYMPHONY_BIN" merge-to-train --concert rev2 --issue 1 --branch "$br1" >/dev/null
    train_head=$(git -C "$train_wt" rev-parse --verify HEAD)

    "$SYMPHONY_BIN" flip-train --concert rev2 >/dev/null
    git merge --no-ff -m "land train a" train/rev2/a >/dev/null
    git worktree remove --force "$train_wt"
    git branch -D train/rev2/a >/dev/null
    if "$SYMPHONY_BIN" record-review --concert rev2 --train a --reviewer baker-street \
      --verdict READY --sha "$train_head" >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "missing train branch ref must exit 1"

    # Mark train a landed -> landed train fails closed with exit 1.
    "$SYMPHONY_BIN" mark-landed --concert rev2 --train a >/dev/null
    if "$SYMPHONY_BIN" record-review --concert rev2 --train a --reviewer baker-street \
      --verdict READY --sha "$train_head" >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "already-landed train must exit 1"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_record_review_golden_and_staleness_after_new_commit
run_test test_record_review_refusals_invalid_verdict_mismatched_sha_landed_and_missing_branch

finish_suite "test_record_review.sh"
