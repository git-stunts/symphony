#!/usr/bin/env bash
# Docker-guarded regression tests for hard train size caps in git-symphony merge-to-train (#10).
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

write_independent_dag_fixture() {
  local path=$1
  cat >"$path" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "0000000000000000000000000000000000000000000000000000000000000010",
  "source": { "repository": "example/cap", "roots": [] },
  "nodes": [
    { "id": "example/cap#1", "title": "Task 1", "state": "open", "status": "open", "wave": 0, "rank": 1 },
    { "id": "example/cap#2", "title": "Task 2", "state": "open", "status": "open", "wave": 0, "rank": 2 },
    { "id": "example/cap#3", "title": "Task 3", "state": "open", "status": "open", "wave": 0, "rank": 3 },
    { "id": "example/cap#4", "title": "Task 4", "state": "open", "status": "open", "wave": 0, "rank": 4 }
  ],
  "edges": { "declared": [], "reduced": [] },
  "frontier": ["example/cap#1", "example/cap#2", "example/cap#3", "example/cap#4"]
}
EOF
}

test_issue10_max_issues_refusal_preserves_state_and_flip_allows_boarding() {
  local tmp repo wt dag
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  setup_repo "$repo"
  write_independent_dag_fixture "$dag"

  (
    cd -- "$repo"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert limi --dag-file "$dag" --allow-unadmitted-dag --worktrees "$wt" --train-max-issues 2 --json)
    assert_jq_eq "$init_out" '.train_limits.max_issues' "2" "persisted max_issues"
    assert_jq_eq "$init_out" '.train_limits.max_files' "null" "default max_files null"
    assert_jq_eq "$init_out" '.train_limits.max_lines' "null" "default max_lines null"

    local c1 wt1 br1 c2 wt2 br2 c3 wt3 br3
    c1=$("$SYMPHONY_BIN" claim-next --concert limi --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "i1.txt" "one" "task 1"
    "$SYMPHONY_BIN" merge-to-train --concert limi --issue "example/cap#1" --branch "$br1" >/dev/null

    c2=$("$SYMPHONY_BIN" claim-next --concert limi --holder w2 --json)
    wt2=$(jq -r '.worktree' <<<"$c2")
    br2=$(jq -r '.branch' <<<"$c2")
    commit_file_in_wt "$wt2" "i2.txt" "two" "task 2"
    local m2
    m2=$("$SYMPHONY_BIN" merge-to-train --concert limi --issue "example/cap#2" --branch "$br2" --json)
    assert_jq_eq "$m2" '.train_ready_to_depart' "true" "exact boundary marks train ready"

    c3=$("$SYMPHONY_BIN" claim-next --concert limi --holder w3 --json)
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")
    commit_file_in_wt "$wt3" "i3.txt" "three" "task 3"

    local train_wt="${wt}/limi/train-a" head_before epoch_before
    head_before=$(git -C "$train_wt" rev-parse HEAD)
    epoch_before=$(git show refs/symphony/concerts/limi/state:payload.json | jq -r '.epoch')

    local err_file="${tmp}/issue_cap.err" rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert limi --issue "example/cap#3" --branch "$br3" --train-max 99 >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "exceeding train_max_issues must exit 1 even with --train-max 99"

    local err_text
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "train_max_issues=2" "error states threshold"
    assert_contains "$err_text" "2/2" "error states measured count"
    assert_contains "$err_text" "git symphony flip-train --concert limi" "error states flip-train recovery"

    local head_after epoch_after
    head_after=$(git -C "$train_wt" rev-parse HEAD)
    epoch_after=$(git show refs/symphony/concerts/limi/state:payload.json | jq -r '.epoch')
    assert_eq "$head_before" "$head_after" "train HEAD unchanged on refusal"
    assert_eq "$epoch_before" "$epoch_after" "concert epoch unchanged on refusal"
    assert_ref_exists "refs/symphony/claims/q/example/cap/3" "true" "claim preserved on refusal"
    assert_path_exists "$wt3" "true" "task worktree preserved on refusal"

    "$SYMPHONY_BIN" flip-train --concert limi >/dev/null
    local m3
    m3=$("$SYMPHONY_BIN" merge-to-train --concert limi --issue "example/cap#3" --branch "$br3" --json)
    assert_jq_eq "$m3" '.train' "b" "boards onto flipped train b"
  )
}

test_issue10_max_files_and_max_lines_with_binary_files_and_zero_mutation() {
  local tmp repo wt dag
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  setup_repo "$repo"
  write_independent_dag_fixture "$dag"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert limd --dag-file "$dag" --allow-unadmitted-dag --worktrees "$wt" \
      --train-max-issues 5 --train-max-files 3 --train-max-lines 4 >/dev/null

    local c1 wt1 br1 c2 wt2 br2 c3 wt3 br3
    c1=$("$SYMPHONY_BIN" claim-next --concert limd --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    printf '\000\001\002\377' >"${wt1}/blob.bin"
    git -C "$wt1" add blob.bin
    printf 'l1\nl2\n' >"${wt1}/t1.txt"
    git -C "$wt1" add t1.txt
    git -C "$wt1" commit -qm "binary + 2 lines"
    "$SYMPHONY_BIN" merge-to-train --concert limd --issue "example/cap#1" --branch "$br1" >/dev/null

    c2=$("$SYMPHONY_BIN" claim-next --concert limd --holder w2 --json)
    wt2=$(jq -r '.worktree' <<<"$c2")
    br2=$(jq -r '.branch' <<<"$c2")
    printf 'l3\nl4\n' >"${wt2}/t2.txt"
    git -C "$wt2" add t2.txt
    git -C "$wt2" commit -qm "2 more lines (exact 3 files, 4 lines)"
    "$SYMPHONY_BIN" merge-to-train --concert limd --issue "example/cap#2" --branch "$br2" >/dev/null

    c3=$("$SYMPHONY_BIN" claim-next --concert limd --holder w3 --json)
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")
    commit_file_in_wt "$wt3" "t3.txt" "overflow" "exceeds file & line caps"

    local train_wt="${wt}/limd/train-a" head_before epoch_before
    head_before=$(git -C "$train_wt" rev-parse HEAD)
    epoch_before=$(git show refs/symphony/concerts/limd/state:payload.json | jq -r '.epoch')

    local err_file="${tmp}/diff_cap.err" rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert limd --issue "example/cap#3" --branch "$br3" >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "exceeding file/line cap must exit 1"
    local err_text
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "train_max_files=3" "error states file threshold"
    assert_contains "$err_text" "git symphony flip-train --concert limd" "error states recovery"

    local head_after epoch_after
    head_after=$(git -C "$train_wt" rev-parse HEAD)
    epoch_after=$(git show refs/symphony/concerts/limd/state:payload.json | jq -r '.epoch')
    assert_eq "$head_before" "$head_after" "train HEAD unchanged on diff cap refusal"
    assert_eq "$epoch_before" "$epoch_after" "epoch unchanged on diff cap refusal"
    assert_ref_exists "refs/symphony/claims/q/example/cap/3" "true" "claim preserved on diff cap refusal"

    "$SYMPHONY_BIN" flip-train --concert limd >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert limd --issue "example/cap#3" --branch "$br3" >/dev/null
    assert_ref_exists "refs/symphony/claims/q/example/cap/3" "false" "boards cleanly after flip"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_issue10_max_issues_refusal_preserves_state_and_flip_allows_boarding
run_test test_issue10_max_files_and_max_lines_with_binary_files_and_zero_mutation

finish_suite "test_train_limits.sh"
