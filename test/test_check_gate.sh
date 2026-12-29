#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${SCRIPT_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${SCRIPT_DIR}/lib/harness.sh"

test_check_gate_golden_and_local_refusals() {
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
    "$SYMPHONY_BIN" init --concert gate1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local train_wt="${wt}/gate1/train-a"
    local empty_head
    empty_head=$(git -C "$train_wt" rev-parse HEAD)
    "$SYMPHONY_BIN" record-review --concert gate1 --train a --reviewer baker-street --verdict READY --sha "$empty_head" >/dev/null

    # 1. Empty train must refuse with exit 1 and code train_empty.
    local rc=0 out=""
    if out=$("$SYMPHONY_BIN" check-gate --concert gate1 --train a --json); then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "empty train must exit 1"
    assert_jq_eq "$out" '.ok' "false" "empty train ok=false"
    assert_jq_eq "$out" '.refusals[0].code' "train_empty" "empty train refusal code"

    # 2. Board issue #1 -> missing/stale review refuses until READY recorded on live HEAD.
    local c1 wt1 br1 b1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert gate1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "a.txt" "from a" "implement #1"
    b1=$("$SYMPHONY_BIN" merge-to-train --concert gate1 --issue 1 --branch "$br1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$b1")

    rc=0
    if out=$("$SYMPHONY_BIN" check-gate --concert gate1 --train a --json); then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "stale review after boarding must exit 1"
    assert_jq_eq "$out" '.refusals[0].code' "review_stale" "stale review code"

    # 3. CHANGES_REQUIRED verdict refuses with review_not_ready.
    "$SYMPHONY_BIN" record-review --concert gate1 --train a --reviewer baker-street --verdict CHANGES_REQUIRED --sha "$sha1" >/dev/null
    rc=0
    if out=$("$SYMPHONY_BIN" check-gate --concert gate1 --train a --json); then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "CHANGES_REQUIRED must exit 1"
    assert_jq_eq "$out" '.refusals[0].code' "review_not_ready" "non-READY refusal code"

    # 4. READY on live HEAD passes with exit 0 and empty refusals.
    "$SYMPHONY_BIN" record-review --concert gate1 --train a --reviewer baker-street --verdict READY --sha "$sha1" >/dev/null
    out=$("$SYMPHONY_BIN" check-gate --concert gate1 --train a --json)
    assert_jq_eq "$out" '.ok' "true" "golden local check-gate ok=true"
    assert_jq_eq "$out" '.refusals | length' "0" "golden local check-gate has zero refusals"
    assert_jq_eq "$out" '.head_sha' "$sha1" "head_sha matches train HEAD"

    # 5. Clean offline --pr-gate-json passes with exit 0.
    local pr_ok="${tmp}/pr-ok.json"
    printf '{"head_sha":"%s","ci":"passing","unresolved_threads":0,"review_decision":"APPROVED","admin_bypass":false}\n' "$sha1" >"$pr_ok"
    out=$("$SYMPHONY_BIN" check-gate --concert gate1 --train a --pr-gate-json "$pr_ok" --json)
    assert_jq_eq "$out" '.ok' "true" "golden PR gate JSON passes"
    assert_jq_eq "$out" '.refusals | length' "0" "golden PR gate JSON has zero refusals"

    # 6. Malformed --pr-gate-json on an otherwise-passing train fails with parse refusal (exit 1).
    local pr_malformed="${tmp}/malformed-pass.json" err_file="${tmp}/malformed-pass.err" err_text=""
    printf '{broken\n' >"$pr_malformed"
    rc=0
    if "$SYMPHONY_BIN" check-gate --concert gate1 --train a --pr-gate-json "$pr_malformed" >/dev/null 2>"$err_file"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "malformed --pr-gate-json on passing train must exit 1"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "invalid --pr-gate-json" "malformed --pr-gate-json reports parse refusal"
  )
}

test_check_gate_pr_refusals_holds_and_malformed_json() {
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
    "$SYMPHONY_BIN" init --concert gate2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local pr_bad="${tmp}/pr-bad.json"
    printf '{"head_sha":"ffffffffffffffffffffffffffffffffffffffff","ci":"failed","unresolved_threads":1,"review_decision":"CHANGES_REQUESTED","admin_bypass":true}\n' >"$pr_bad"

    local rc=0 out=""
    if out=$("$SYMPHONY_BIN" check-gate --concert gate2 --train a --pr-gate-json "$pr_bad" --json); then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "failing PR gate must exit 1"
    assert_jq_eq "$out" '.ok' "false" "failing PR gate ok=false"
    assert_jq_eq "$out" '[.refusals[].code] | join(",")' \
      "train_empty,review_missing,pr_head_sha_mismatch,pr_ci_failed,pr_unresolved_threads,pr_changes_requested,pr_admin_bypass" \
      "all simultaneous refusals emitted in deterministic order"

    # Malformed PR gate JSON fails closed with parse refusal (exit 1); unreadable file exits 2.
    local pr_malformed="${tmp}/malformed.json" err_file="${tmp}/malformed.err" err_text=""
    printf '{broken\n' >"$pr_malformed"
    rc=0
    if "$SYMPHONY_BIN" check-gate --concert gate2 --train a --pr-gate-json "$pr_malformed" >/dev/null 2>"$err_file"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "malformed --pr-gate-json must exit 1"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "invalid --pr-gate-json" "malformed --pr-gate-json emits parse refusal on stderr"

    rc=0
    if "$SYMPHONY_BIN" check-gate --concert gate2 --train a --pr-gate-json "${tmp}/missing.json" >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "2" "$rc" "unreadable --pr-gate-json must exit 2"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_check_gate_golden_and_local_refusals
run_test test_check_gate_pr_refusals_holds_and_malformed_json

finish_suite "test_check_gate.sh"
