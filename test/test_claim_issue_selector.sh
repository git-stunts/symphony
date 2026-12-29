#!/usr/bin/env bash
# Tests for `claim-next --issue`: claim exactly the named task when it is admissible under
# every frontier rule, and otherwise refuse with the rule that withholds it.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

# Frontier of example/sel: #1 (rank 1), #3 (rank 2), #5 and #6 (both hold device/gpu),
# #7 (dispatch hold), #8 and #9 (both need the single slot of meter "runner"). #2 waits for #1.
# example/other#3 is a foreign node that shares its number with example/sel#3.
write_selector_dag() {
  local path=$1
  cat >"$path" <<'EOF'
{
  "source": { "repository": "example/sel", "roots": [] },
  "nodes": [
    { "id": "example/sel#1", "title": "Top rank", "state": "open", "status": "open", "rank": 1, "holds": [] },
    { "id": "example/sel#3", "title": "Second rank", "state": "open", "status": "open", "rank": 2, "holds": [] },
    { "id": "example/sel#5", "title": "GPU one", "state": "open", "status": "open", "rank": 3, "holds": ["device/gpu"] },
    { "id": "example/sel#6", "title": "GPU two", "state": "open", "status": "open", "rank": 4, "holds": ["device/gpu"] },
    { "id": "example/sel#7", "title": "Withheld", "state": "open", "status": "blocked", "rank": 5, "holds": [] },
    { "id": "example/sel#8", "title": "Runner one", "state": "open", "status": "open", "rank": 6, "meters": ["runner"] },
    { "id": "example/sel#9", "title": "Runner two", "state": "open", "status": "open", "rank": 7, "meters": ["runner"] },
    { "id": "example/sel#2", "title": "Waits for top", "state": "blocked", "status": "open", "holds": [] },
    { "id": "example/other#3", "title": "Foreign", "state": "open", "status": "open", "holds": [] },
    { "id": "example/sel#4", "title": "Finished", "state": "done" }
  ],
  "edges": { "declared": [{ "from": "example/sel#1", "to": "example/sel#2" }] }
}
EOF
}

# Creates a repository with concert sel1 and enters it.
setup_selector_concert() {
  local tmp=$1
  setup_repo "${tmp}/repo"
  write_selector_dag "${tmp}/dag.json"
  cd -- "${tmp}/repo"
  "$SYMPHONY_BIN" init --concert sel1 --dag-file "${tmp}/dag.json" --worktrees "${tmp}/wt" >/dev/null 2>&1
}

# Asserts that claiming <selector> exits 1, names <rule> on stderr and in the JSON, and mutates nothing.
assert_claim_refused() {
  local tmp=$1 selector=$2 rule=$3 detail=$4
  local refs_before refs_after rc=0 out err
  refs_before=$(git for-each-ref refs/symphony refs/heads)
  if "$SYMPHONY_BIN" claim-next --concert sel1 --issue "$selector" --holder w9 --json >"${tmp}/out" 2>"${tmp}/err"; then
    rc=0
  else
    rc=$?
  fi
  out=$(cat -- "${tmp}/out")
  err=$(cat -- "${tmp}/err")
  assert_eq "1" "$rc" "claim-next --issue ${selector} is refused (stderr: ${err})"
  assert_contains "$err" "$rule" "stderr names the rule for ${selector}"
  assert_contains "$err" "$detail" "stderr explains the refusal of ${selector}"
  assert_jq_eq "$out" '.event' "claim-refused" "refusal event for ${selector}"
  assert_jq_eq "$out" '.rule' "$rule" "refusal rule for ${selector}"
  refs_after=$(git for-each-ref refs/symphony refs/heads)
  assert_eq "$refs_before" "$refs_after" "refused claim of ${selector} changes no ref"
}

test_claims_named_task_that_is_not_rank_one() {
  local tmp
  tmp=$(make_temp_dir)
  (
    setup_selector_concert "$tmp"
    local named top
    named=$("$SYMPHONY_BIN" claim-next --concert sel1 --issue "Example/SEL#3" --holder w1 --json)
    assert_jq_eq "$named" '.issue' "example/sel#3" "claims the named task"
    assert_jq_eq "$named" '.holder' "w1" "records the holder"
    [[ -d "${tmp}/wt/sel1/example--sel--issue-3" ]] || fail_assert "named task worktree must exist"

    named=$("$SYMPHONY_BIN" claim-next --concert sel1 --issue 5 --holder w2 --json)
    assert_jq_eq "$named" '.issue' "example/sel#5" "unambiguous numeric selector works"

    top=$("$SYMPHONY_BIN" claim-next --concert sel1 --holder w3 --json)
    assert_jq_eq "$top" '.issue' "example/sel#1" "without --issue the top-ranked task is claimed"
  )
}

test_refuses_blocked_claimed_and_unknown_tasks() {
  local tmp
  tmp=$(make_temp_dir)
  (
    setup_selector_concert "$tmp"
    assert_claim_refused "$tmp" "example/sel#2" "prerequisites" "example/sel#1"
    assert_claim_refused "$tmp" "example/sel#99" "unknown-issue" "example/sel#99"

    "$SYMPHONY_BIN" claim-next --concert sel1 --issue 1 --holder w1 >/dev/null
    assert_claim_refused "$tmp" "example/sel#1" "already-claimed" "w1"
  )
}

test_refuses_every_other_inadmissible_state() {
  local tmp
  tmp=$(make_temp_dir)
  (
    setup_selector_concert "$tmp"
    assert_claim_refused "$tmp" "example/other#3" "execution-scope" "example/sel"
    assert_claim_refused "$tmp" "example/sel#4" "done" "example/sel#4"
    assert_claim_refused "$tmp" "example/sel#7" "dispatch-hold" "status_blocked"

    "$SYMPHONY_BIN" claim-next --concert sel1 --issue 5 --holder w1 >/dev/null
    assert_claim_refused "$tmp" "example/sel#6" "holds-conflict" "device/gpu"

    "$SYMPHONY_BIN" claim-next --concert sel1 --issue 8 --holder w1 >/dev/null
    assert_claim_refused "$tmp" "example/sel#9" "meter-capacity" "runner"

    "$SYMPHONY_BIN" park --concert sel1 --issue "example/sel#3" --kind blocked --reason "wait" >/dev/null
    assert_claim_refused "$tmp" "example/sel#3" "parked" "D-001"

    # Board #1 on train a, flip to train b (anti-chain wave boundary), board its dependent #2
    # on train b, then eject #1 from train a: the boarded #2 becomes ejection-held.
    local c1 wt1 m1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert sel1 --issue 1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    commit_file_in_wt "$wt1" "one.txt" "one" "implement #1"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert sel1 --issue 1 --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")
    assert_claim_refused "$tmp" "example/sel#1" "already-boarded" "example/sel#1"

    "$SYMPHONY_BIN" flip-train --concert sel1 >/dev/null
    local c2 wt2 m2
    c2=$("$SYMPHONY_BIN" claim-next --concert sel1 --issue 2 --holder w1 --json)
    wt2=$(jq -r '.worktree' <<<"$c2")
    commit_file_in_wt "$wt2" "two.txt" "two" "implement #2"
    m2=$("$SYMPHONY_BIN" merge-to-train --concert sel1 --issue 2 --json)
    assert_jq_eq "$m2" '.issue' "example/sel#2" "dependent boarded"
    "$SYMPHONY_BIN" eject --concert sel1 --train a --issue 1 --merge-sha "$sha1" --reason "broken" >/dev/null
    assert_claim_refused "$tmp" "example/sel#2" "ejection-hold" "example/sel#2"
  )
}

test_ambiguous_and_malformed_selectors_are_usage_errors() {
  local tmp
  tmp=$(make_temp_dir)
  (
    setup_selector_concert "$tmp"
    local selector rc claims err expected
    for selector in "3" "" "not-an-issue"; do
      rc=0
      expected="invalid issue identifier"
      if [[ $selector == "3" ]]; then
        expected="ambiguous numeric issue selector"
      fi
      if "$SYMPHONY_BIN" claim-next --concert sel1 --issue "$selector" --holder w1 >/dev/null 2>"${tmp}/err"; then
        rc=0
      else
        rc=$?
      fi
      assert_eq "2" "$rc" "claim-next --issue '${selector}' exits 2"
      err=$(cat -- "${tmp}/err")
      assert_contains "$err" "$expected" "claim-next --issue '${selector}' explains the usage error"
    done
    claims=$(git for-each-ref refs/symphony/claims/)
    assert_eq "" "$claims" "usage errors create no claim"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_claims_named_task_that_is_not_rank_one
run_test test_refuses_blocked_claimed_and_unknown_tasks
run_test test_refuses_every_other_inadmissible_state
run_test test_ambiguous_and_malformed_selectors_are_usage_errors

finish_suite "test_claim_issue_selector.sh"
