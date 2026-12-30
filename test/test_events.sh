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
  "$SYMPHONY_BIN" init --concert "${1:-c1}" --dag-file "$root/dag" --plan-file "$root/plan" --worktrees "$root/wt" --json >/dev/null
}

feed() {
  "$SYMPHONY_BIN" events --concert c1 --consumer east --json "$@"
}

ack() {
  local token
  token=$(jq -er .receipt <<<"$1")
  feed --ack "$token" >/dev/null
}

test_shallow() {
  setup_concert
  local state origin first root_oid
  state=refs/symphony/concerts/c1/state
  origin="file://$root/repo"
  root_oid=$(git rev-parse "$state")
  "$SYMPHONY_BIN" claim-next --concert c1 --holder w1 --json >/dev/null
  setup_repo "$root/shallow"
  cd -- "$root/shallow"
  git fetch --depth=1 "$origin" "$state:$state"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --json 2>"$root/error"; then return 1; fi
  grep -F 'shallow' "$root/error"
  if git show-ref --verify --quiet refs/symphony-events/v1/c1/east; then return 1; fi
  git fetch --unshallow "$origin" "$state:$state"
  first=$(feed)
  jq -e --arg root "$root_oid" '.coverage.state == "contiguous" and .sequence == 1 and .events[0].source == $root and (.events|length) >= 2' <<<"$first"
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
  feed | jq -e '.pending == false and .events == [] and (has("receipt")|not)'
  local ref=refs/symphony/concerts/c1/state blob tree next
  blob=$(git show "$ref:payload.json" |
    jq '.train_issues.a += [(.train_issues.a[-1] | .merge_sha="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")]' |
    git hash-object -w --stdin)
  tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
  next=$(git commit-tree "$tree" -p "$ref" -m 'symphony(c1): merged example/demo#1 to train/c1/a epoch=4')
  git update-ref "$ref" "$next"
  feed | jq -e '(.events|length)==3 and (.events|all(.head=="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"))'
  # The receiver log remains addressable even after source ref cleanup.
  git update-ref -d refs/symphony/concerts/c1/state
  local retained
  retained=$(git show "$previous:payload.json")
  jq -e --argjson original "$first" '. == ($original | del(.receipt))' <<<"$retained"
}

remote() {
  feed --pr 7 --head "$HEAD_SHA" --timeout 3 "$@"
}

setup_remote() {
  setup_concert
  export HEAD_SHA=1111111111111111111111111111111111111111
  export ACTUAL_SHA=$HEAD_SHA
  export OUTCOME=passed STATE=OPEN
  cat >"$root/gh-wait" <<'WAIT'
#!/bin/bash
if [[ -n ${MOVE_TO:-} ]]; then
  git update-ref refs/symphony/concerts/c1/state "$MOVE_TO" || exit 1
fi
[[ $2 == https://github.com/example/demo/pull/7 && $3 == --head && $4 == "$HEAD_SHA" && $5 == --timeout && $6 == 3 ]] || exit 1
if [[ $OUTCOME == reviewed ]]; then
  [[ $# == 8 && $1 == review && $7 == --by && $8 == reviewer ]] || exit 1
else
  [[ $# == 6 && $1 == checks ]] || exit 1
fi
code=0
case $OUTCOME in failed) code=1;; disconnected) code=9;; esac
echo '{"event":"run","run":"one","seq":0}'
printf '{"event":"result","_schema":{"id":"gh-wait.snapshot","version":"1.1.0"},"trigger":"attach","run":"one","seq":2,"pr":"%s","head":"%s","actual":"%s","outcome":"%s","private":"sentinel"}\n' "$2" "$4" "${ATTACH_HEAD:-$HEAD_SHA}" "waiting"
printf '{"event":"result","_schema":{"id":"gh-wait.snapshot","version":"1.1.0"},"trigger":"event","run":"one","seq":3,"pr":"%s","head":"%s","actual":"%s","outcome":"%s","private":"sentinel"}\n' "$2" "$4" "${EVENT_HEAD:-$HEAD_SHA}" "waiting"
printf '{"event":"result","_schema":{"id":"gh-wait.snapshot","version":"1.1.0"},"trigger":"stop","run":"one","seq":4,"pr":"%s","head":"%s","actual":"%s","outcome":"%s","private":"sentinel"}\n' "$2" "$4" "${WAKE_HEAD:-$HEAD_SHA}" "$OUTCOME"
[[ ${FAULT:-} != truncated ]] || exit 0
printf '{"event":"end","run":"%s","seq":5,"status":%s}\n' "${RUN_ID:-one}" "${END_CODE:-$code}"
exit "${EXIT_CODE:-$code}"
WAIT
  cat >"$root/gh" <<'VIEW'
#!/bin/bash
[[ $1 == pr && $2 == view && $3 == https://github.com/example/demo/pull/7 ]] || exit 1
printf '{"number":7,"headRefOid":"%s","state":"%s","reviewDecision":"APPROVED"}\n' "$ACTUAL_SHA" "$STATE"
VIEW
  chmod +x "$root/gh" "$root/gh-wait"
  export PATH="$root:$PATH"
  local received
  received=$(feed)
  ack "$received"
}

test_ambiguous_snapshot() {
  setup_remote
  STATE='OPEN","state":"MERGED'
  remote | jq -e '.health=="gap" and (.events|all(.kind!="pr_merged"))'
}

test_envelope() {
  setup_remote
  local batch fault
  OUTCOME=failed
  batch=$(remote)
  jq -e '.health == "healthy" and .events[0].result == "failed"' <<<"$batch"
  ack "$batch"
  OUTCOME=passed
  for fault in EVENT_HEAD=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa EXIT_CODE=130 FAULT=truncated RUN_ID=two END_CODE=130 WAKE_HEAD=2222222222222222222222222222222222222222; do
    export "${fault?}"
    batch=$(remote)
    jq -e '.health == "gap" and (.events | all(.kind != "check_result"))' <<<"$batch"
    ack "$batch"
    unset "${fault%%=*}"
  done
}

check_cursor() {
  setup_concert
  local state ref first tree later oid current blob
  state=refs/symphony/concerts/c1/state
  ref=refs/symphony-events/v1/c1/east
  first=$(feed)
  if [[ $1 == acknowledged ]]; then ack "$first"; fi
  "$SYMPHONY_BIN" claim-next --concert c1 --holder w1 --json >/dev/null
  later=$(git rev-parse "$state")
  blob=$(git show "$ref:payload.json" | jq --arg later "$later" 'select(.cursor != $later) | .cursor=$later' -e | git hash-object -w --stdin)
  tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
  oid=$(git commit-tree "$tree" -m 'cursor moved to a later valid state')
  git update-ref "$ref" "$oid"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --json >/dev/null; then return 1; fi
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --json --ack "$oid" >/dev/null; then return 1; fi
  current=$(git rev-parse "$ref")
  [[ $current == "$oid" ]]
}

test_pending_cursor() { check_cursor pending; }
test_acknowledged_cursor() { check_cursor acknowledged; }

test_corrupt() {
  setup_concert
  local ref blob tree oid original field current
  ref=refs/symphony-events/v1/c1/east
  original=$(feed)
  for field in 'del(.version)' 'del(.sequence)' 'del(.events)' 'del(.events[0].id)' 'del(.cursor)' 'del(.coverage)' \
      '.remote_id="bad"' '.merged_ids=[]' '.merged_ids={"bad":true}' '.merged_ids={("a"*64):false}'; do
    blob=$(jq "del(.receipt) | $field" <<<"$original" | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    oid=$(git commit-tree "$tree" -m 'malformed receipt')
    git update-ref "$ref" "$oid"
    if "$SYMPHONY_BIN" events --concert c1 --consumer east --json >/dev/null || "$SYMPHONY_BIN" events --concert c1 --consumer east --json --ack "$oid" >/dev/null; then return 1; fi
    current=$(git rev-parse "$ref")
    [[ $current == "$oid" ]]
  done
}

test_identity() {
  setup_remote
  local ref tree oid
  ref=refs/symphony/concerts/c1/state
  local received
  received=$(remote)
  ack "$received"
  tree=$(git rev-parse "$ref^{tree}")
  oid=$(git commit-tree "$tree" -m 'recreated')
  git update-ref "$ref" "$oid"
  local fresh
  fresh=$(remote)
  jq -e '.duplicate == false and .coverage.state == "gap" and (.events|any(.kind == "check_result"))' <<<"$fresh"
  ack "$fresh"
}

test_environment() {
  setup_concert
  local status=0
  PATH=$root "$SYMPHONY_BIN" events --concert c1 --consumer east --json || status=$?
  [[ $status == 2 ]]
  cd "$root"
  status=0
  "$SYMPHONY_BIN" events --concert c1 --consumer east --json || status=$?
  [[ $status == 2 ]]
}

test_interior_dot() {
  setup_concert c1.
  "$SYMPHONY_BIN" events --concert c1. --consumer east --json | jq -e '.pending'
}

test_first_binding() {
  setup_concert
  printf '%s\n' '{"nodes":[],"edges":{"declared":[]}}' >"$root/empty"
  "$SYMPHONY_BIN" init --concert unbound --dag-file "$root/empty" --allow-unadmitted-dag --worktrees "$root/other" --json >/dev/null
  "$SYMPHONY_BIN" refresh-dag --concert unbound --dag-file "$root/empty" --allow-unadmitted-dag --repo example/demo --json >/dev/null
  local batch receipt
  batch=$("$SYMPHONY_BIN" events --concert unbound --consumer east --json)
  jq -e '.events[0].repository==null and .events[0].kind=="train_changed" and
      .events[-1].repository=="example/demo" and .coverage.state=="contiguous"' <<<"$batch"
  receipt=$(jq -er .receipt <<<"$batch")
  "$SYMPHONY_BIN" events --concert unbound --consumer east --ack "$receipt" --json >/dev/null
}

test_repository() {
  setup_remote
  local ref tree oid blob
  ref=refs/symphony/concerts/c1/state
  local received
  received=$(remote)
  local pending token
  pending=$("$SYMPHONY_BIN" events --concert c1 --consumer west --json)
  token=$(jq -er .receipt <<<"$pending")
  ack "$received"
  blob=$(git show "$ref:payload.json" | jq '.execution_repo = "example/other"' | git hash-object -w --stdin)
  tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
  oid=$(git commit-tree "$tree" -m 'replacement')
  git update-ref "$ref" "$oid"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --json 2>"$root/error"; then return 1; fi
  grep -F 'repository changed' "$root/error"
  local replay=0 acknowledge=0
  "$SYMPHONY_BIN" events --concert c1 --consumer west --json >/dev/null || replay=$?
  "$SYMPHONY_BIN" events --concert c1 --consumer west --ack "$token" --json >/dev/null || acknowledge=$?
  [[ $replay == 1 && $acknowledge == 1 ]]
  local current
  current=$(git rev-parse refs/symphony-events/v1/c1/west)
  [[ $current == "$token" ]]
  git update-ref -d "$ref" "$oid"
  current=$("$SYMPHONY_BIN" events --concert c1 --consumer west --json)
  [[ $current == "$pending" ]]
  "$SYMPHONY_BIN" events --concert c1 --consumer west --ack "$token" --json >/dev/null
  local original restored
  original=$(jq -r .cursor <<<"$received")
  oid=$(git commit-tree "$tree" -p "$original" -m 'symphony(c1): reclaim example/demo#1 epoch=2')
  restored=$(git commit-tree "$original^{tree}" -p "$oid" -m restored)
  git update-ref "$ref" "$restored"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --json 2>"$root/error"; then return 1; fi
  grep -F 'history identity mismatch' "$root/error"
}

test_merged() {
  setup_remote
  local batch
  STATE=MERGED OUTCOME=reviewed
  batch=$(remote --by reviewer)
  jq -e '.events|any(.kind == "pr_merged" and .reviewer == null)' <<<"$batch"
  ack "$batch"
  OUTCOME=passed
  remote | jq -e '[.events[].kind] == ["check_result"]'
}

test_gap_on_new_head() {
  setup_remote
  export ACTUAL_SHA=2222222222222222222222222222222222222222
  local batch
  export FAULT=truncated
  batch=$(remote)
  jq -e --arg head "$HEAD_SHA" --arg actual "$ACTUAL_SHA" '
    .health == "gap" and .coverage.github == "gap" and
    (.events|any(.kind == "superseded" and .head == $head and .actual == $actual)) and
    (.events|any(.kind == "source_gap")) and (.events|all(.kind != "check_result"))' <<<"$batch"
}

setup_numeric_claim() {
  setup_concert
  local blob tree claim
  blob=$(printf '%s\n' '{"concert_id":"c1","issue":"1","issue_num":1}' | git hash-object -w --stdin)
  tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
  claim=$(git commit-tree "$tree" -m "legacy claim")
  git update-ref refs/symphony/claims/1 "$claim"
}

test_foreign_reclaim() {
  setup_numeric_claim
  "$SYMPHONY_BIN" reclaim --concert c1 --issue other/repo#1 --reason interrupted --json >/dev/null
  feed | jq -e '.coverage.state=="gap" and (.events|any(.kind=="history_gap")) and
    (.events|all(.kind!="capacity_released"))'
}

test_legacy_reclaim() {
  setup_numeric_claim
  "$SYMPHONY_BIN" reclaim --concert c1 --issue example/demo#1 --reason interrupted --json >/dev/null
  feed | jq -e '.events|any(.kind=="capacity_released" and .issue=="example/demo#1")'
  local ref=refs/symphony/concerts/c1/state old next selector
  old=$(git rev-parse "$ref")
  for selector in 1 '#1' unknown; do
    next=$(git commit-tree "$old^{tree}" -p "$old" -m "symphony(c1): reclaim $selector epoch=3")
    git update-ref "$ref" "$next" "$old"
    old=$next
  done
  "$SYMPHONY_BIN" events --concert c1 --consumer west --json |
    jq -e '.coverage.state=="gap" and (.events|any(.kind=="history_gap")) and
      ([.events[]|select(.kind=="history_gap")]|length==3) and
      ([.events[]|select(.kind=="capacity_released" and .issue=="example/demo#1")]|length==1)'
}

test_duplicate_binding() {
  setup_concert
  local batch token blob tree next ref=refs/symphony/concerts/c1/state
  batch=$(feed)
  token=$(jq -er .receipt <<<"$batch")
  blob=$(git show "$ref:payload.json" | jq -c . |
    sed 's|^{|{"execution_repo":"example/other",|' | git hash-object -w --stdin)
  tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
  next=$(git commit-tree "$tree" -p "$ref" -m ambiguous)
  git update-ref "$ref" "$next"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --ack "$token" --json; then return 1; fi
  git rev-parse refs/symphony-events/v1/c1/east | grep -Fx "$token"
}

test_zero_merge() {
  setup_concert
  local ref=refs/symphony/concerts/c1/state claim worktree branch blob tree next
  claim=$("$SYMPHONY_BIN" claim-next --concert c1 --holder w1 --json)
  worktree=$(jq -r .worktree <<<"$claim")
  branch=$(jq -r .branch <<<"$claim")
  commit_file_in_wt "$worktree" a "new" "worker"
  "$SYMPHONY_BIN" merge-to-train --concert c1 --issue 1 --branch "$branch" --json >/dev/null
  blob=$(git show "$ref:payload.json" | jq '.train_issues.a[-1].merge_sha=("0"*40)' | git hash-object -w --stdin)
  tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
  next=$(git commit-tree "$tree" -p "$ref" -m 'symphony(c1): merged example/demo#1 to train/c1/a epoch=4')
  git update-ref "$ref" "$next"
  if "$SYMPHONY_BIN" events --concert c1 --consumer east --json; then return 1; fi
  if git show-ref --verify --quiet refs/symphony-events/v1/c1/east; then return 1; fi
}

test_superseded() {
  setup_remote
  export OUTCOME=superseded END_CODE=5 EXIT_CODE=5 STATE=MERGED
  remote | jq -e '.health=="gap" and (.events|any(.kind=="source_gap")) and
    (.events|any(.kind=="pr_merged")) and (.events|all(.kind!="superseded"))'
}

test_park_capacity() {
  setup_concert
  local batch
  "$SYMPHONY_BIN" claim-next --concert c1 --issue 1 --holder w1 --json >/dev/null
  "$SYMPHONY_BIN" park --concert c1 --issue 1 --kind blocked --reason wait >/dev/null
  "$SYMPHONY_BIN" park --concert c1 --issue 2 --kind blocked --reason wait >/dev/null
  batch=$(feed)
  jq -e '([.events[]|select(.kind=="capacity_released")|.issue]==["example/demo#1"]) and
    (.events|any(.issue=="example/demo#2" and .kind=="state_changed"))' <<<"$batch"
}

test_consumer_ref() {
  setup_concert
  local name status
  for name in east.lock east..west east.; do
    status=0
    "$SYMPHONY_BIN" events --concert c1 --consumer "$name" --json || status=$?
    [[ $status == 2 ]]
  done
}

test_null_heads() {
  setup_remote
  local zero=0000000000000000000000000000000000000000 batch status=0
  "$SYMPHONY_BIN" events --concert c1 --consumer east --pr 7 --head "$zero" --timeout 3 --json || status=$?
  [[ $status == 2 ]]
  batch=$(ACTUAL_SHA=$zero remote)
  jq -e '.health=="gap" and (.events|any(.kind=="source_gap"))' <<<"$batch"
  ack "$batch"
  export OUTCOME=superseded END_CODE=5 EXIT_CODE=5 WAKE_HEAD=$zero
  remote | jq -e '.health=="gap" and (.events|all(.kind!="superseded"))'
}

test_returned_head() {
  setup_remote
  export OUTCOME=superseded END_CODE=5 EXIT_CODE=5 STATE=MERGED
  export WAKE_HEAD=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
  remote | jq -e --arg wake "${WAKE_HEAD,,}" --arg head "$HEAD_SHA" '
    .health=="superseded" and (.events|any(.kind=="superseded" and .actual==$wake)) and
    (.events|any(.kind=="pr_merged" and .actual==$head))'
}

test_replaced_commit() {
  setup_concert
  local ref=refs/symphony/concerts/c1/state first middle last alternate
  first=$(git rev-parse "$ref")
  middle=$(git commit-tree "$first^{tree}" -p "$first" -m middle)
  last=$(git commit-tree "$first^{tree}" -p "$middle" -m last)
  git update-ref "$ref" "$last"
  alternate=$(git commit-tree "$first^{tree}" -p "$first" -m 'symphony(c1): reclaim example/demo#1')
  git replace "$last" "$alternate"
  feed | jq -e --arg middle "$middle" '.coverage.state=="contiguous" and
    .events[1].source==$middle and .events[2].kind=="state_changed"'
}

test_distinct_gaps() {
  setup_remote
  local ref=refs/symphony/concerts/c1/state replacement
  replacement=$(git commit-tree "$ref^{tree}" -m 'symphony(c1): reclaim 1 epoch=3')
  git update-ref "$ref" "$replacement"
  feed | jq -e '[.events[]|select(.kind=="history_gap")|.id] | unique | length==2'
}

test_first_wait() {
  setup_remote
  local ref=refs/symphony/concerts/c1/state
  MOVE_TO=$(git commit-tree "$ref^{tree}" -m replacement)
  export MOVE_TO
  "$SYMPHONY_BIN" events --concert c1 --consumer west --pr 7 --head "$HEAD_SHA" --timeout 3 --json |
    jq -e '.coverage.state=="gap" and (.events|any(.kind=="history_gap"))'
}

test_state_during_wait() {
  setup_remote
  local ref=refs/symphony/concerts/c1/state tip batch
  batch=$(remote)
  ack "$batch"
  tip=$(git rev-parse "$ref")
  MOVE_TO=$(git commit-tree "$tip^{tree}" -p "$tip" -m 'symphony(c1): reclaim example/demo#1 epoch=2')
  export MOVE_TO
  batch=$(remote)
  jq -e --arg tip "$MOVE_TO" '.pending and .cursor==$tip and
    (.events|any(.kind=="capacity_released" and .source==$tip))' <<<"$batch"
  ack "$batch"
  MOVE_TO=$(git commit-tree "$tip^{tree}" -m replacement)
  remote | jq -e --arg tip "$MOVE_TO" '.cursor==$tip and .health=="gap"'
}

test_remote() {
  setup_remote
  local batch replay
  batch=$(remote)
  jq -e '.events|any(.kind == "check_result" and .pr == 7 and .result == "passed")' <<<"$batch"
  [[ $batch != *sentinel* ]]
  ack "$batch"
  export SYMPHONY_NOW=1700000060
  batch=$(remote)
  jq -e '.observed_at == "2023-11-14T22:14:20Z" and .duplicate == true and .events == []' <<<"$batch"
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
run_test test_shallow
run_test test_replaced_commit
run_test test_distinct_gaps
run_test test_first_wait
run_test test_legacy_reclaim
run_test test_foreign_reclaim
run_test test_duplicate_binding
run_test test_zero_merge
run_test test_superseded
run_test test_null_heads
run_test test_consumer_ref
run_test test_park_capacity
run_test test_returned_head
run_test test_local
run_test test_gap_on_new_head
run_test test_remote
run_test test_state_during_wait
run_test test_pending_cursor
run_test test_acknowledged_cursor
run_test test_corrupt
run_test test_envelope
run_test test_ambiguous_snapshot
run_test test_identity
run_test test_repository
run_test test_first_binding
run_test test_environment
run_test test_interior_dot
run_test test_merged
finish_suite test_events.sh
