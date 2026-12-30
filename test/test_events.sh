#!/usr/bin/env bash
# Event delivery through real concert refs with deterministic GitHub boundaries.
set -euo pipefail
shopt -s inherit_errexit
TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_SCRIPT_PATH="${TEST_DIR}/test_events.sh"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

setup_concert() {
  root=$(make_temp_dir)
  setup_repo "$root/repo"
  write_dag_fixture "$root/dag"
  write_plan_fixture "$root/plan"
  cd -- "$root/repo"
  export SYMPHONY_NOW=1700000000
  "$SYMPHONY_BIN" init --concert c1 --dag-file "$root/dag" --plan-file "$root/plan" --worktrees "$root/wt" --json >/dev/null
}

feed() {
  "$SYMPHONY_BIN" events --concert c1 --consumer east --json "$@"
}

ack() {
  local token
  token=$(jq -er .receipt <<<"$1")
  feed --ack "$token" >/dev/null
}

test_local() {
  setup_concert
  local first claim batch replay previous worktree branch
  first=$(feed)
  jq -e '.version == 1 and .consumer == "east" and .concert == "c1" and .repository == "example/demo" and .last_processed == null' <<<"$first"
  claim=$("$SYMPHONY_BIN" claim-next --concert c1 --holder w1 --json)
  worktree=$(jq -r .worktree <<<"$claim")
  branch=$(jq -r .branch <<<"$claim")
  commit_file_in_wt "$worktree" a "new" "worker"
  "$SYMPHONY_BIN" merge-to-train --concert c1 --issue 1 --branch "$branch" --json >/dev/null
  replay=$(feed)
  [[ $replay == "$first" ]]
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --ack bad; then return 1; fi
  ack "$first"
  batch=$(feed)
  if [[ ${SYMPHONY_EXPORT_FIXTURE:-} == 1 ]]; then
    printf '%s\n' "$first" "$batch" >/evidence/artifacts/receipts.jsonl
  fi
  previous=$(jq -r .receipt <<<"$first")
  jq -e --arg previous "$previous" '
    .last_processed == $previous and .coverage.state == "contiguous" and .coverage.github == "not_requested" and
    ([.events[].kind] | contains(["worker_completed","capacity_released","train_changed"])) and
    (.events | all(.id | length > 0))' <<<"$batch"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --ack "$previous"; then return 1; fi
  replay=$(feed)
  [[ $replay == "$batch" ]]
  ack "$batch"
  feed | jq -e '.events == []'
  # The receiver log remains addressable even after source ref cleanup.
  git update-ref -d refs/symphony/concerts/c1/state
  local retained
  retained=$(git show "$previous:payload.json")
  jq -e --argjson original "$first" '. == ($original | del(.receipt))' <<<"$retained"
}

remote() {
  feed --pr 7 --head "$HEAD_SHA" --timeout 3 "$@"
}

test_remote() {
  setup_concert
  local batch replay
  export HEAD_SHA=1111111111111111111111111111111111111111
  export ACTUAL_SHA=$HEAD_SHA
  export OUTCOME=passed STATE=OPEN
  cat >"$root/gh-wait" <<'WAIT'
#!/bin/bash
[[ $2 == https://github.com/example/demo/pull/7 && $3 == --head && $4 == "$HEAD_SHA" && $5 == --timeout && $6 == 3 ]] || exit 1
printf '{"event":"result","pr":"%s","head":"%s","outcome":"%s","private":"sentinel"}\n' "$2" "$4" "$OUTCOME"
WAIT
  cat >"$root/gh" <<'VIEW'
#!/bin/bash
[[ $1 == pr && $2 == view && $3 == https://github.com/example/demo/pull/7 ]] || exit 1
printf '{"number":7,"headRefOid":"%s","state":"%s","reviewDecision":"APPROVED"}\n' "$ACTUAL_SHA" "$STATE"
VIEW
  chmod +x "$root/gh" "$root/gh-wait"
  export PATH="$root:$PATH"
  batch=$(feed)
  ack "$batch"
  batch=$(remote)
  jq -e '.events|any(.kind == "check_result" and .pr == 7 and .result == "passed")' <<<"$batch"
  [[ $batch != *sentinel* ]]
  ack "$batch"
  batch=$(remote)
  jq -e '.duplicate == true and .events == []' <<<"$batch"
  OUTCOME=reviewed
  batch=$(remote --by reviewer)
  jq -e '.events|any(.kind == "review_changed" and .result == "reviewed")' <<<"$batch"
  ack "$batch"
  OUTCOME=disconnected STATE=MERGED
  batch=$(remote)
  jq -e '.coverage.github == "gap" and .health == "gap" and (.events|any(.kind == "pr_merged"))' <<<"$batch"
  replay=$(feed)
  [[ $replay == "$batch" ]]
  ack "$batch"
  ACTUAL_SHA=2222222222222222222222222222222222222222
  OUTCOME=passed STATE=OPEN
  remote | jq -e --arg head "$HEAD_SHA" --arg actual "$ACTUAL_SHA" '
    .health == "superseded" and (.events|any(.head == $head and .actual == $actual)) and
    (.events|all(.kind != "check_result"))'
}

if [[ ${1:-} == --run ]]; then "$2"; exit; fi
run_test test_local
run_test test_remote
finish_suite test_events.sh
