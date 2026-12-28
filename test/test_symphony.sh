#!/usr/bin/env bash
# Core hermetic test suite for git-symphony. Runs strictly inside the isolated Docker container.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

test_init_frontier_claim_merge_unlocks_downstream() {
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
    init_out=$("$SYMPHONY_BIN" init --concert c1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --json)
    assert_jq_eq "$init_out" '.epoch' "1" "init epoch"
    assert_jq_eq "$init_out" '.frontier_count' "2" "initial frontier count"
    assert_jq_eq "$init_out" '.active_train.branch' "train/c1/a" "active train branch"

    local f_out
    f_out=$("$SYMPHONY_BIN" frontier --concert c1 --json)
    assert_jq_eq "$f_out" 'map(.id) | join(",")' "example/demo#1,example/demo#3" "initial frontier order"

    local c1_out c1_wt c1_br
    c1_out=$("$SYMPHONY_BIN" claim-next --concert c1 --holder w1 --json)
    assert_jq_eq "$c1_out" '.issue' "example/demo#1" "first claimed issue"
    assert_jq_eq "$c1_out" '.epoch' "2" "epoch after claim"
    c1_wt=$(jq -r '.worktree' <<<"$c1_out")
    c1_br=$(jq -r '.branch' <<<"$c1_out")
    commit_file_in_wt "$c1_wt" "api.txt" "api v1" "implement #1"

    local m1_out
    m1_out=$("$SYMPHONY_BIN" merge-to-train --concert c1 --issue 1 --branch "$c1_br" --train-max 2 --json)
    assert_jq_eq "$m1_out" '.epoch' "3" "epoch after merge #1"
    assert_jq_eq "$m1_out" '.newly_unlocked | map(.id) | join(",")' "example/demo#2" "merge #1 unlocks #2"
    assert_jq_eq "$m1_out" '.train_ready_to_depart' "false" "not ready to depart at 1/2"

    local c3_out c3_wt c3_br m3_out
    c3_out=$("$SYMPHONY_BIN" claim-next --concert c1 --holder w2 --json)
    assert_jq_eq "$c3_out" '.issue' "example/demo#3" "second claimed issue"
    c3_wt=$(jq -r '.worktree' <<<"$c3_out")
    c3_br=$(jq -r '.branch' <<<"$c3_out")
    commit_file_in_wt "$c3_wt" "cli.txt" "cli flag" "implement #3"

    m3_out=$("$SYMPHONY_BIN" merge-to-train --concert c1 --issue 3 --branch "$c3_br" --train-max 2 --json)
    assert_jq_eq "$m3_out" '.train_ready_to_depart' "true" "train ready to depart at train-max 2"

    local doctor_out
    doctor_out=$(GIT_LOCKS_STORE=self git-locks doctor)
    assert_jq_eq "$doctor_out" '.healthy' "true" "git-locks doctor healthy"
  )
}

test_merge_conflict_aborts_cleanly_and_preserves_claim() {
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
    "$SYMPHONY_BIN" init --concert conf1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null
    local c1 c3 wt1 wt3 br1 br3
    c1=$("$SYMPHONY_BIN" claim-next --concert conf1 --holder w1 --json)
    c3=$("$SYMPHONY_BIN" claim-next --concert conf1 --holder w2 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")

    commit_file_in_wt "$wt1" "README.txt" "from issue 1" "edit README in #1"
    commit_file_in_wt "$wt3" "README.txt" "from issue 3" "edit README in #3"

    "$SYMPHONY_BIN" merge-to-train --concert conf1 --issue 1 --branch "$br1" >/dev/null

    local err_file="${tmp}/conflict.err" err_text="" rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert conf1 --issue 3 --branch "$br3" >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "merge conflict must exit 1"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "git merge --abort" "conflict message explains abort"

    local train_wt="${wt}/conf1/train-a" train_status=""
    train_status=$(git -C "$train_wt" status --porcelain)
    assert_eq "" "$train_status" "train worktree must remain clean after conflict"
    assert_ref_exists "refs/symphony/claims/q/example/demo/3" "true" "claim ref preserved after conflict"
  )
}

test_flip_train_and_mark_landed() {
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
    "$SYMPHONY_BIN" init --concert flip1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null
    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert flip1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "a.txt" "from a" "implement #1"
    "$SYMPHONY_BIN" merge-to-train --concert flip1 --issue 1 --branch "$br1" >/dev/null

    local flip_out
    flip_out=$("$SYMPHONY_BIN" flip-train --concert flip1 --json)
    assert_jq_eq "$flip_out" '.active_train.slug' "b" "auto-incremented train slug b"
    assert_jq_eq "$flip_out" '.active_train.branch' "train/flip1/b" "stacked train b branch"
    assert_jq_eq "$flip_out" '.active_train.base_ref' "train/flip1/a" "train b stacked off train a"
    assert_file_exists "${wt}/flip1/train-b/a.txt" "true" "train b inherits train a commits"

    local land_out
    land_out=$("$SYMPHONY_BIN" mark-landed --concert flip1 --train a --json)
    assert_jq_eq "$land_out" '.train' "a" "landed train slug"

    local st
    st=$("$SYMPHONY_BIN" status --concert flip1 --json)
    assert_jq_eq "$st" '.in_flight_trains | length' "0" "in_flight cleared after mark-landed"
    assert_jq_eq "$st" '.landed_trains | length' "1" "landed_trains count"
  )
}

test_park_discoveries_refresh_dag_and_unpark() {
  local tmp repo wt dag dag2 plan ev
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  dag2="${tmp}/dag2.json"
  plan="${tmp}/plan.jsonl"
  ev="${tmp}/evidence.txt"
  setup_repo "$repo"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"
  printf 'missing dependency on #3 observed in unit test\n' >"$ev"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert pk1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null
    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert pk1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "wip.txt" "partial work" "wip on #1"

    local p_out
    p_out=$("$SYMPHONY_BIN" park --concert pk1 --issue 1 --kind missing-edge --reason "needs #3 first" --evidence "$ev" --json)
    assert_jq_eq "$p_out" '.ticket.id' "D-001" "discovery ticket id"
    assert_ref_exists "refs/symphony/claims/q/example/demo/1" "false" "claim removed on park"
    assert_ref_exists "refs/heads/${br1}" "true" "branch preserved on park"

    local f_parked
    f_parked=$("$SYMPHONY_BIN" frontier --concert pk1 --json)
    assert_jq_eq "$f_parked" 'map(.id) | join(",")' "example/demo#3" "parked issue excluded from frontier"

    local d_list d_res
    d_list=$("$SYMPHONY_BIN" discoveries --concert pk1 --status open --json)
    assert_jq_eq "$d_list" 'length' "1" "one open discovery"
    d_res=$("$SYMPHONY_BIN" discovery-resolve --concert pk1 --id D-001 --resolution "added edge 3->1 in DAG" --json)
    assert_jq_eq "$d_res" '.ticket.status' "resolved" "ticket resolved"

    jq '.nodes |= map(if .id == "example/demo#1" then .title = "Foundation API (revised)" else . end)' "$dag" >"$dag2"
    local ref_out
    ref_out=$("$SYMPHONY_BIN" refresh-dag --concert pk1 --dag-file "$dag2" --plan-file "$plan" --json)
    assert_jq_eq "$ref_out" '.frontier_count' "1" "still parked before unpark"

    "$SYMPHONY_BIN" unpark --concert pk1 --issue 1 --reason "DAG updated" >/dev/null
    local c_resumed
    c_resumed=$("$SYMPHONY_BIN" claim-next --concert pk1 --holder w2 --json)
    assert_jq_eq "$c_resumed" '.issue' "example/demo#1" "unparked #1 back at top of frontier"
    assert_jq_eq "$c_resumed" '.resumed_branch' "true" "resumed preserved branch"
    assert_jq_eq "$c_resumed" '.title' "Foundation API (revised)" "refreshed DAG title visible"
  )
}

test_eject_reverts_merge_and_reports_impacted_downstream() {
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
    "$SYMPHONY_BIN" init --concert ej1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local c1 wt1 br1 m1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert ej1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "one.txt" "from one" "implement #1"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert ej1 --issue 1 --branch "$br1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")

    local c3 wt3 br3
    c3=$("$SYMPHONY_BIN" claim-next --concert ej1 --holder w2 --json)
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")
    commit_file_in_wt "$wt3" "three.txt" "from three" "implement #3"
    "$SYMPHONY_BIN" merge-to-train --concert ej1 --issue 3 --branch "$br3" >/dev/null

    local c2 wt2 br2
    c2=$("$SYMPHONY_BIN" claim-next --concert ej1 --holder w1 --json)
    assert_jq_eq "$c2" '.issue' "example/demo#2" "claim #2"
    wt2=$(jq -r '.worktree' <<<"$c2")
    br2=$(jq -r '.branch' <<<"$c2")
    commit_file_in_wt "$wt2" "two.txt" "from two" "implement #2"
    "$SYMPHONY_BIN" merge-to-train --concert ej1 --issue 2 --branch "$br2" >/dev/null

    local c4
    c4=$("$SYMPHONY_BIN" claim-next --concert ej1 --holder w3 --json)
    assert_jq_eq "$c4" '.issue' "example/demo#4" "claim #4"

    local ej_out
    ej_out=$("$SYMPHONY_BIN" eject --concert ej1 --train a --issue 1 --merge-sha "$sha1" --reason "broke integration" --json)
    assert_jq_eq "$ej_out" '.impacted_merged | join(",")' "example/demo#2" "impacted merged downstream"
    assert_jq_eq "$ej_out" '.impacted_claimed | join(",")' "example/demo#4" "impacted claimed downstream"
    assert_file_exists "${wt}/ej1/train-a/one.txt" "false" "one.txt reverted on train"
    assert_file_exists "${wt}/ej1/train-a/two.txt" "true" "unrelated two.txt kept on train"

    local st
    st=$("$SYMPHONY_BIN" status --concert ej1 --json)
    assert_jq_eq "$st" '.merged_tasks | index("example/demo#1") != null' "false" "#1 removed from merged_tasks"
    assert_jq_eq "$st" '.parked_tasks | has("example/demo#1")' "true" "#1 parked after eject"
  )
}

test_resume_reconciles_wiped_worktrees_and_reclaims_orphaned_claim() {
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
    "$SYMPHONY_BIN" init --concert res1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local c1 c3 wt1 wt3 br1 br3
    c1=$("$SYMPHONY_BIN" claim-next --concert res1 --holder w1 --json)
    c3=$("$SYMPHONY_BIN" claim-next --concert res1 --holder w2 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")

    commit_file_in_wt "$wt3" "cli.txt" "cli ok" "implement #3"
    "$SYMPHONY_BIN" merge-to-train --concert res1 --issue 3 --branch "$br3" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert res1 --json >/dev/null

    commit_file_in_wt "$wt1" "partial-api.txt" "saved before crash" "wip commit #1"

    # Simulate host crash / wiped worktrees directory
    rm -rf -- "${wt}/res1"

    local res_out
    res_out=$("$SYMPHONY_BIN" resume --concert res1 --json)
    assert_jq_eq "$res_out" '.reconciled_trains[] | select(.slug == "b") | .status' "reattached" "active train b reattached"
    assert_jq_eq "$res_out" '.reconciled_trains[] | select(.slug == "a") | .status' "reattached" "in-flight train a reattached"
    assert_jq_eq "$res_out" '.orphaned_claims | length' "1" "orphaned claim detected"
    assert_jq_eq "$res_out" '.orphaned_claims[0].issue' "example/demo#1" "orphaned issue is #1"
    assert_jq_eq "$res_out" '.orphaned_claims[0].branch_exists' "true" "orphaned branch still exists"
    assert_jq_eq "$res_out" '.orphaned_claims[0].worktree_exists' "false" "orphaned worktree detected missing"

    local rec_out
    rec_out=$("$SYMPHONY_BIN" reclaim --concert res1 --issue 1 --reason "worker crashed" --json)
    assert_jq_eq "$rec_out" '.branch_preserved' "true" "branch preserved on reclaim"

    local c1_again wt1_again saved_text
    c1_again=$("$SYMPHONY_BIN" claim-next --concert res1 --holder w3 --json)
    assert_jq_eq "$c1_again" '.issue' "example/demo#1" "re-claimed #1"
    assert_jq_eq "$c1_again" '.resumed_branch' "true" "re-attached preserved branch"
    wt1_again=$(jq -r '.worktree' <<<"$c1_again")
    saved_text=$(cat -- "${wt1_again}/partial-api.txt")
    assert_eq "saved before crash" "$saved_text" "prior commit preserved"

    local m1_out
    m1_out=$("$SYMPHONY_BIN" merge-to-train --concert res1 --issue 1 --branch "$br1" --json)
    assert_jq_eq "$m1_out" '.train_branch' "train/res1/b" "boarded onto active train b"
    assert_jq_eq "$m1_out" '.newly_unlocked | map(.id) | join(",")' "example/demo#2" "unlocked #2 after resume"
  )
}

test_init_adopt_train_with_boarded_issues() {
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
    git checkout -q -b train/b
    printf 'boarded 1 and 3\n' >preexisting.txt
    git add preexisting.txt
    git commit -qm "pre-boarded work for #1 and #3"
    git checkout -q main

    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert ad1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --adopt-train train/b --boarded 1,3 --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/b" "adopted train branch"
    assert_jq_eq "$init_out" '.active_train.slug' "b" "derived slug b"
    assert_jq_eq "$init_out" '.active_train.adopted' "true" "marked adopted"
    assert_jq_eq "$init_out" '.merged_tasks | join(",")' "example/demo#1,example/demo#3" "pre-boarded merged_tasks"
    assert_jq_eq "$init_out" '.frontier | map(.id) | join(",")' "example/demo#2" "#2 immediately unlocked on frontier"

    local train_wt pre_text
    train_wt=$(jq -r '.active_train.worktree' <<<"$init_out")
    pre_text=$(cat -- "${train_wt}/preexisting.txt")
    assert_eq "boarded 1 and 3" "$pre_text" "existing train/b commits untouched"

    local c2 wt2 br2 m2
    c2=$("$SYMPHONY_BIN" claim-next --concert ad1 --holder w1 --json)
    assert_jq_eq "$c2" '.issue' "example/demo#2" "claim #2"
    wt2=$(jq -r '.worktree' <<<"$c2")
    br2=$(jq -r '.branch' <<<"$c2")
    commit_file_in_wt "$wt2" "svc.txt" "service ok" "implement #2"
    m2=$("$SYMPHONY_BIN" merge-to-train --concert ad1 --issue 2 --branch "$br2" --json)
    assert_jq_eq "$m2" '.newly_unlocked | map(.id) | join(",")' "example/demo#4" "merge #2 unlocks #4"

    local c4 wt4 br4 m4
    c4=$("$SYMPHONY_BIN" claim-next --concert ad1 --holder w1 --json)
    assert_jq_eq "$c4" '.issue' "example/demo#4" "claim #4"
    wt4=$(jq -r '.worktree' <<<"$c4")
    br4=$(jq -r '.branch' <<<"$c4")
    commit_file_in_wt "$wt4" "int.txt" "integration ok" "implement #4"
    m4=$("$SYMPHONY_BIN" merge-to-train --concert ad1 --issue 4 --branch "$br4" --json)
    assert_jq_eq "$m4" '.frontier_remaining' "0" "DAG rolled to completion"
    assert_jq_eq "$m4" '.train_ready_to_depart' "true" "train ready to depart when DAG complete"

    "$SYMPHONY_BIN" cleanup --concert ad1 >/dev/null
    assert_ref_exists "refs/heads/train/b" "true" "cleanup preserves adopted train/b branch"
    assert_ref_exists "refs/symphony/concerts/ad1/state" "false" "concert state ref deleted"
  )
}

test_cleanup_guards_active_claims_and_prunes_finished() {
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
    "$SYMPHONY_BIN" init --concert cl1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null
    "$SYMPHONY_BIN" claim-next --concert cl1 --holder w1 >/dev/null

    local rc=0
    if "$SYMPHONY_BIN" cleanup --concert cl1 >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "cleanup refuses while active claim exists"

    "$SYMPHONY_BIN" reclaim --concert cl1 --issue 1 >/dev/null
    "$SYMPHONY_BIN" cleanup --concert cl1 >/dev/null
    assert_ref_exists "refs/symphony/concerts/cl1/state" "false" "state ref deleted"
    assert_ref_exists "refs/heads/train/cl1/a" "false" "concert train branch deleted"
  )
}

test_missing_git_locks_fails_with_clear_install_hint() {
  local tmp fake_bin err_file tool_path tool_name
  tmp=$(make_temp_dir)
  fake_bin="${tmp}/bin"
  err_file="${tmp}/missing.err"
  mkdir -p -- "$fake_bin"
  for tool_name in git jq bash dirname basename; do
    tool_path=$(command -v "$tool_name")
    ln -s "$tool_path" "${fake_bin}/${tool_name}"
  done

  local rc=0 err_text=""
  if PATH="$fake_bin" "$SYMPHONY_BIN" status --concert x >/dev/null 2>"$err_file"; then
    rc=0
  else
    rc=$?
  fi
  assert_eq "2" "$rc" "missing git-locks must exit 2"
  err_text=$(cat -- "$err_file")
  assert_contains "$err_text" "https://github.com/git-stunts/locks" "install hint points to git-stunts/locks"
}

test_bad_arguments_fail_closed() {
  local rc=0
  if "$SYMPHONY_BIN" init --concert "../bad" >/dev/null 2>&1; then rc=0; else rc=$?; fi
  assert_eq "2" "$rc" "invalid concert id exits 2"

  if "$SYMPHONY_BIN" park --concert c1 --issue 1 --kind bogus --reason x >/dev/null 2>&1; then rc=0; else rc=$?; fi
  assert_eq "2" "$rc" "invalid park kind exits 2"

  if "$SYMPHONY_BIN" unknown-subcmd >/dev/null 2>&1; then rc=0; else rc=$?; fi
  assert_eq "2" "$rc" "unknown subcommand exits 2"
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_init_frontier_claim_merge_unlocks_downstream
run_test test_merge_conflict_aborts_cleanly_and_preserves_claim
run_test test_flip_train_and_mark_landed
run_test test_park_discoveries_refresh_dag_and_unpark
run_test test_eject_reverts_merge_and_reports_impacted_downstream
run_test test_resume_reconciles_wiped_worktrees_and_reclaims_orphaned_claim
run_test test_init_adopt_train_with_boarded_issues
run_test test_cleanup_guards_active_claims_and_prunes_finished
run_test test_missing_git_locks_fails_with_clear_install_hint
run_test test_bad_arguments_fail_closed

finish_suite "test_symphony.sh"
