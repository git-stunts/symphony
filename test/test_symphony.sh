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

    git merge --no-ff -m "land train a" train/flip1/a >/dev/null

    local train_a_tip
    train_a_tip=$(git rev-parse --verify refs/heads/train/flip1/a)
    "$SYMPHONY_BIN" record-review --concert flip1 --train a --reviewer baker-street --verdict READY --sha "$train_a_tip" >/dev/null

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

    # Flip train a -> b before boarding Wave 1 #2 (depends on #1 on train a).
    "$SYMPHONY_BIN" flip-train --concert ej1 >/dev/null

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
    assert_file_exists "${wt}/ej1/train-a/three.txt" "true" "unrelated three.txt kept on train a"
    assert_file_exists "${wt}/ej1/train-b/two.txt" "true" "two.txt kept on stacked train b"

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
    init_out=$("$SYMPHONY_BIN" init --concert ad1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --max-in-flight-trains 2 --adopt-train train/b --boarded 1,3 --json)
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
    # Flip off adopted train/b (which holds pre-boarded #1,#3) before boarding Wave 1 #2.
    "$SYMPHONY_BIN" flip-train --concert ad1 >/dev/null
    m2=$("$SYMPHONY_BIN" merge-to-train --concert ad1 --issue 2 --branch "$br2" --json)
    assert_jq_eq "$m2" '.newly_unlocked | map(.id) | join(",")' "example/demo#4" "merge #2 unlocks #4"

    local c4 wt4 br4 m4
    c4=$("$SYMPHONY_BIN" claim-next --concert ad1 --holder w1 --json)
    assert_jq_eq "$c4" '.issue' "example/demo#4" "claim #4"
    wt4=$(jq -r '.worktree' <<<"$c4")
    br4=$(jq -r '.branch' <<<"$c4")
    commit_file_in_wt "$wt4" "int.txt" "integration ok" "implement #4"
    # Flip again before boarding Wave 2 #4 (depends on #2).
    "$SYMPHONY_BIN" flip-train --concert ad1 >/dev/null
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

# Runs git-symphony from inside <cwd> (which the command may delete) and captures its
# exit status, stdout, and stderr into RUN_RC, RUN_OUT, and RUN_ERR.
run_symphony_from() {
  local cwd=$1 capture_dir=$2
  shift 2
  RUN_RC=0
  if (cd -- "$cwd" && "$SYMPHONY_BIN" "$@") >"${capture_dir}/run.out" 2>"${capture_dir}/run.err"; then
    RUN_RC=0
  else
    RUN_RC=$?
  fi
  RUN_OUT=$(cat -- "${capture_dir}/run.out")
  RUN_ERR=$(cat -- "${capture_dir}/run.err")
}

test_worktree_removal_succeeds_from_inside_the_removed_worktree() {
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
    local init_out train_wt
    init_out=$("$SYMPHONY_BIN" init --concert cwd1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --json)
    train_wt=$(jq -r '.active_train.worktree' <<<"$init_out")

    # merge-to-train from inside the task worktree being boarded.
    local c1 wt1 locks_left
    c1=$("$SYMPHONY_BIN" claim-next --concert cwd1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    commit_file_in_wt "$wt1" "one.txt" "one" "implement #1"
    run_symphony_from "$wt1" "$tmp" merge-to-train --concert cwd1 --issue 1 --json
    assert_eq "0" "$RUN_RC" "merge-to-train from inside the task worktree (stderr: ${RUN_ERR})"
    assert_jq_eq "$RUN_OUT" '.event' "merge-to-train" "merge-to-train emits its normal JSON"
    assert_jq_eq "$RUN_OUT" '.newly_unlocked | map(.id) | join(",")' "example/demo#2" "downstream task reported as unlocked"
    [[ ! -d $wt1 ]] || fail_assert "boarded task worktree must be removed"
    locks_left=$(GIT_LOCKS_STORE=self git-locks list)
    assert_eq "" "$locks_left" "merge-to-train releases its git-locks keys"

    # park keeps the worktree and resolves a relative --evidence path against the caller's cwd.
    local c2 wt2
    c2=$("$SYMPHONY_BIN" claim-next --concert cwd1 --holder w1 --json)
    wt2=$(jq -r '.worktree' <<<"$c2")
    printf 'relative evidence\n' >"${wt2}/evidence.log"
    run_symphony_from "$wt2" "$tmp" park --concert cwd1 --issue "example/demo#3" --kind blocked --reason "wait" --evidence evidence.log --json
    assert_eq "0" "$RUN_RC" "park from inside the task worktree (stderr: ${RUN_ERR})"
    assert_jq_eq "$RUN_OUT" '.ticket.evidence' "relative evidence" "park reads relative evidence"
    [[ -d $wt2 ]] || fail_assert "park must keep the task worktree"
    rm -- "${wt2}/evidence.log"

    # reclaim from inside the claimed worktree.
    local c3 wt3
    c3=$("$SYMPHONY_BIN" claim-next --concert cwd1 --holder w1 --json)
    wt3=$(jq -r '.worktree' <<<"$c3")
    run_symphony_from "$wt3" "$tmp" reclaim --concert cwd1 --issue "example/demo#2" --json
    assert_eq "0" "$RUN_RC" "reclaim from inside the claimed worktree (stderr: ${RUN_ERR})"
    assert_jq_eq "$RUN_OUT" '.branch_preserved' "true" "reclaim preserves the branch"
    [[ ! -d $wt3 ]] || fail_assert "reclaimed worktree must be removed"
    assert_ref_exists "refs/symphony/claims/q/example/demo/2" "false" "claim released"

    # cleanup from inside the active train worktree.
    run_symphony_from "$train_wt" "$tmp" cleanup --concert cwd1 --json
    assert_eq "0" "$RUN_RC" "cleanup from inside the train worktree (stderr: ${RUN_ERR})"
    assert_jq_eq "$RUN_OUT" '.cleaned' "true" "cleanup emits its normal JSON"
    assert_ref_exists "refs/symphony/concerts/cwd1/state" "false" "state ref deleted"
    [[ ! -d "${wt}/cwd1" ]] || fail_assert "managed worktree root must be removed"
    locks_left=$(GIT_LOCKS_STORE=self git-locks list)
    assert_eq "" "$locks_left" "cleanup releases its git-locks keys"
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

test_issue4_noop_merge_equal_tips_and_uncommitted_edits_preserved() {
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
    "$SYMPHONY_BIN" init --concert noop1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert noop1 --holder w1 --json)
    assert_jq_eq "$c1" '.issue' "example/demo#1" "claimed #1"
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")

    local train_wt="${wt}/noop1/train-a"
    local train_before state_before disc_before claim_before front_before
    train_before=$(git -C "$train_wt" rev-parse HEAD)
    state_before=$(git rev-parse refs/symphony/concerts/noop1/state)
    disc_before=$(git rev-parse refs/symphony/concerts/noop1/discoveries)
    claim_before=$(git rev-parse refs/symphony/claims/q/example/demo/1)
    front_before=$("$SYMPHONY_BIN" frontier --concert noop1 --json)

    # 1. Equal tips with clean worktree MUST be refused before mutating anything.
    local err1="${tmp}/noop1.err" rc1=0
    if "$SYMPHONY_BIN" merge-to-train --concert noop1 --issue 1 --branch "$br1" --json >/dev/null 2>"$err1"; then
      rc1=0
    else
      rc1=$?
    fi
    assert_eq "1" "$rc1" "equal-tip no-op merge must exit 1"
    local err1_txt train_after state_after disc_after claim_after front_after
    err1_txt=$(cat -- "$err1")
    train_after=$(git -C "$train_wt" rev-parse HEAD)
    state_after=$(git rev-parse refs/symphony/concerts/noop1/state)
    disc_after=$(git rev-parse refs/symphony/concerts/noop1/discoveries)
    claim_after=$(git rev-parse refs/symphony/claims/q/example/demo/1)
    front_after=$("$SYMPHONY_BIN" frontier --concert noop1 --json)
    assert_contains "$err1_txt" "no-op" "diagnostic explains no-op refusal"
    assert_eq "$train_before" "$train_after" "train HEAD unchanged after clean no-op refusal"
    assert_eq "$state_before" "$state_after" "state ref unchanged after clean no-op refusal"
    assert_eq "$disc_before" "$disc_after" "discoveries ref unchanged"
    assert_eq "$claim_before" "$claim_after" "claim ref preserved"
    assert_eq "$front_before" "$front_after" "frontier unchanged (#2 still blocked)"

    # 2. Equal tips with uncommitted edits MUST be refused AND preserve uncommitted worktree edits.
    printf 'wip uncommitted change\n' >"${wt1}/draft.txt"
    local rc2=0
    if "$SYMPHONY_BIN" merge-to-train --concert noop1 --issue 1 --branch "$br1" --json >/dev/null 2>&1; then
      rc2=0
    else
      rc2=$?
    fi
    assert_eq "1" "$rc2" "uncommitted-only no-op merge must exit 1"
    local train_after2 state_after2 claim_after2 draft_txt
    train_after2=$(git -C "$train_wt" rev-parse HEAD)
    state_after2=$(git rev-parse refs/symphony/concerts/noop1/state)
    claim_after2=$(git rev-parse refs/symphony/claims/q/example/demo/1)
    draft_txt=$(cat -- "${wt1}/draft.txt")
    assert_eq "$train_before" "$train_after2" "train HEAD unchanged after dirty no-op refusal"
    assert_eq "$state_before" "$state_after2" "state ref unchanged after dirty no-op refusal"
    assert_eq "$claim_before" "$claim_after2" "claim ref preserved with dirty worktree"
    assert_file_exists "${wt1}/draft.txt" "true" "uncommitted edit preserved in task worktree"
    assert_eq "wip uncommitted change" "$draft_txt" "uncommitted file contents intact"
  )
}

test_issue4_noop_merge_strict_ancestor_cannot_inherit_other_task_sha() {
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
    "$SYMPHONY_BIN" init --concert noop2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    # Claim both #1 and #3 before boarding either.
    local c1 c3 wt3 br1 br3
    c1=$("$SYMPHONY_BIN" claim-next --concert noop2 --holder w1 --json)
    c3=$("$SYMPHONY_BIN" claim-next --concert noop2 --holder w2 --json)
    assert_jq_eq "$c1" '.issue' "example/demo#1" "claimed #1"
    assert_jq_eq "$c3" '.issue' "example/demo#3" "claimed #3"
    br1=$(jq -r '.branch' <<<"$c1")
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")

    # Board real change for #3; unchanged #1 is now a strict ancestor behind train HEAD.
    commit_file_in_wt "$wt3" "three.txt" "task 3" "implement #3"
    local m3 sha3
    m3=$("$SYMPHONY_BIN" merge-to-train --concert noop2 --issue 3 --branch "$br3" --json)
    sha3=$(jq -r '.merge_sha' <<<"$m3")

    local train_wt="${wt}/noop2/train-a"
    local state_before claim1_before
    state_before=$(git rev-parse refs/symphony/concerts/noop2/state)
    claim1_before=$(git rev-parse refs/symphony/claims/q/example/demo/1)

    local rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert noop2 --issue 1 --branch "$br1" --json >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "strict-ancestor no-op merge for #1 must exit 1"
    local train_after state_after claim1_after
    train_after=$(git -C "$train_wt" rev-parse HEAD)
    state_after=$(git rev-parse refs/symphony/concerts/noop2/state)
    claim1_after=$(git rev-parse refs/symphony/claims/q/example/demo/1)
    assert_eq "$sha3" "$train_after" "train HEAD remains #3 merge SHA"
    assert_eq "$state_before" "$state_after" "state ref untouched"
    assert_eq "$claim1_before" "$claim1_after" "claim #1 untouched"

    local st
    st=$("$SYMPHONY_BIN" status --concert noop2 --json)
    assert_jq_eq "$st" '.merged_tasks | join(",")' "example/demo#3" "only #3 in merged_tasks"
    assert_jq_eq "$st" '.train_issues.a | length' "1" "#1 did not inherit #3 merge SHA"
    assert_jq_eq "$st" '.frontier | length' "0" "#2 stays blocked"
  )
}

assert_train_checkout_refused() {
  local wt_path=$1 train=$2
  shift 2
  local tip checkout refs err rc actual_checkout actual_tip actual_refs
  tip=$(git rev-parse "refs/heads/$train")
  for checkout in HEAD refs/heads/scratch refs/heads/alias; do
    if [[ $checkout == HEAD ]]; then
      git -C "$wt_path" switch -q --detach "$tip"
    elif [[ $checkout == refs/heads/alias ]]; then
      git symbolic-ref "$checkout" "refs/heads/$train"
      git -C "$wt_path" symbolic-ref HEAD "$checkout"
    else
      git -C "$wt_path" switch -q -c scratch "$tip"
    fi
    refs=$(git for-each-ref refs/heads refs/symphony)
    rc=0
    err=$("$SYMPHONY_BIN" "$@" 2>&1) || rc=$?
    assert_eq 1 "$rc" "$1 rejects $checkout at the train tip"
    assert_contains "$err" "refs/heads/$train" "diagnostic identifies expected train ref"
    actual_checkout=$(git -C "$wt_path" symbolic-ref --quiet --no-recurse HEAD) || {
      assert_eq 1 "$?" "detached symbolic ref status"
      actual_checkout=HEAD
    }
    actual_tip=$(git -C "$wt_path" rev-parse HEAD)
    actual_refs=$(git for-each-ref refs/heads refs/symphony)
    assert_eq "$checkout" "$actual_checkout" "checkout preserved"
    assert_eq "$tip" "$actual_tip" "checkout tip preserved"
    assert_eq "$refs" "$actual_refs" "branches, claims, pending merges, discoveries and state preserved"
  done
  git -C "$wt_path" symbolic-ref HEAD "refs/heads/$train"
}

test_issue4_genuine_merge_parents_and_retry_no_duplicate() {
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
    "$SYMPHONY_BIN" init --concert noop3 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert noop3 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")

    local train_wt="${wt}/noop3/train-a"
    local before_train task_tip
    before_train=$(git -C "$train_wt" rev-parse HEAD)
    commit_file_in_wt "$wt1" "one.txt" "real change" "implement #1"
    task_tip=$(git rev-parse "refs/heads/${br1}")

    local m1 sha1 p1 p2
    assert_train_checkout_refused "$train_wt" train/noop3/a merge-to-train --concert noop3 --issue 1 --branch "$br1" --json
    m1=$("$SYMPHONY_BIN" merge-to-train --concert noop3 --issue 1 --branch "$br1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")
    local boarded_tip
    boarded_tip=$(git rev-parse refs/heads/train/noop3/a)
    assert_eq "$sha1" "$boarded_tip" "recorded train received the merge"
    p1=$(git -C "$train_wt" rev-parse "${sha1}^1")
    p2=$(git -C "$train_wt" rev-parse "${sha1}^2")
    assert_eq "$before_train" "$p1" "merge first parent equals prior train tip"
    assert_eq "$task_tip" "$p2" "merge second parent equals task branch tip"
    assert_jq_eq "$m1" '.newly_unlocked | map(.id) | join(",")' "example/demo#2" "#2 unlocked once"
    assert_ref_exists "refs/symphony/claims/q/example/demo/1" "false" "claim released once"

    local state_after_first
    state_after_first=$(git rev-parse refs/symphony/concerts/noop3/state)

    # Retrying merge-to-train must not create a second merge, ledger entry, or unlock.
    local rc_retry=0
    if "$SYMPHONY_BIN" merge-to-train --concert noop3 --issue 1 --branch "$br1" --json >/dev/null 2>&1; then
      rc_retry=0
    else
      rc_retry=$?
    fi
    assert_eq "1" "$rc_retry" "retry after completed merge exits 1"
    local train_after_retry state_after_retry
    train_after_retry=$(git -C "$train_wt" rev-parse HEAD)
    state_after_retry=$(git rev-parse refs/symphony/concerts/noop3/state)
    assert_eq "$sha1" "$train_after_retry" "no second merge on retry"
    assert_eq "$state_after_first" "$state_after_retry" "state unchanged on retry"
    local st
    st=$("$SYMPHONY_BIN" status --concert noop3 --json)
    assert_jq_eq "$st" '.train_issues.a | length' "1" "exactly one ledger entry for #1"
  )
}

test_issue5_eject_swapped_pair_refused_in_both_directions() {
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
    "$SYMPHONY_BIN" init --concert ejm1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local c1 c3 wt1 wt3 br1 br3 m1 m3 sha1 sha3
    c1=$("$SYMPHONY_BIN" claim-next --concert ejm1 --holder w1 --json)
    c3=$("$SYMPHONY_BIN" claim-next --concert ejm1 --holder w2 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")

    commit_file_in_wt "$wt1" "one.txt" "task 1 content" "implement #1"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert ejm1 --issue 1 --branch "$br1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")

    commit_file_in_wt "$wt3" "three.txt" "task 3 content" "implement #3"
    m3=$("$SYMPHONY_BIN" merge-to-train --concert ejm1 --issue 3 --branch "$br3" --json)
    sha3=$(jq -r '.merge_sha' <<<"$m3")

    local train_wt="${wt}/ejm1/train-a"
    local head_before state_before disc_before
    head_before=$(git -C "$train_wt" rev-parse HEAD)
    state_before=$(git rev-parse refs/symphony/concerts/ejm1/state)
    disc_before=$(git rev-parse refs/symphony/concerts/ejm1/discoveries)

    # Direction 1: eject #1 with #3's merge SHA -> MUST refuse before revert!
    local rc1=0
    if "$SYMPHONY_BIN" eject --concert ejm1 --train a --issue 1 --merge-sha "$sha3" --reason "swapped 1/3" --json >/dev/null 2>&1; then
      rc1=0
    else
      rc1=$?
    fi
    assert_eq "1" "$rc1" "eject #1 with #3 SHA refused with exit 1"
    local head_after1 wt_status1 state_after1 disc_after1 one_txt1 three_txt1
    head_after1=$(git -C "$train_wt" rev-parse HEAD)
    wt_status1=$(git -C "$train_wt" status --porcelain)
    state_after1=$(git rev-parse refs/symphony/concerts/ejm1/state)
    disc_after1=$(git rev-parse refs/symphony/concerts/ejm1/discoveries)
    one_txt1=$(cat -- "${train_wt}/one.txt")
    three_txt1=$(cat -- "${train_wt}/three.txt")
    assert_eq "$head_before" "$head_after1" "train HEAD unchanged after swapped 1/3"
    assert_eq "" "$wt_status1" "train worktree clean after swapped 1/3"
    assert_eq "$state_before" "$state_after1" "state ref unchanged after swapped 1/3"
    assert_eq "$disc_before" "$disc_after1" "discoveries ref unchanged after swapped 1/3"
    assert_eq "task 1 content" "$one_txt1" "one.txt intact"
    assert_eq "task 3 content" "$three_txt1" "three.txt intact"

    # Direction 2: eject #3 with #1's merge SHA -> MUST refuse before revert!
    local rc2=0
    if "$SYMPHONY_BIN" eject --concert ejm1 --train a --issue 3 --merge-sha "$sha1" --reason "swapped 3/1" --json >/dev/null 2>&1; then
      rc2=0
    else
      rc2=$?
    fi
    assert_eq "1" "$rc2" "eject #3 with #1 SHA refused with exit 1"
    local head_after2 wt_status2 state_after2 disc_after2 one_txt2 three_txt2
    head_after2=$(git -C "$train_wt" rev-parse HEAD)
    wt_status2=$(git -C "$train_wt" status --porcelain)
    state_after2=$(git rev-parse refs/symphony/concerts/ejm1/state)
    disc_after2=$(git rev-parse refs/symphony/concerts/ejm1/discoveries)
    one_txt2=$(cat -- "${train_wt}/one.txt")
    three_txt2=$(cat -- "${train_wt}/three.txt")
    assert_eq "$head_before" "$head_after2" "train HEAD unchanged after swapped 3/1"
    assert_eq "" "$wt_status2" "train worktree clean after swapped 3/1"
    assert_eq "$state_before" "$state_after2" "state ref unchanged after swapped 3/1"
    assert_eq "$disc_before" "$disc_after2" "discoveries ref unchanged after swapped 3/1"
    assert_eq "task 1 content" "$one_txt2" "one.txt still intact"
    assert_eq "task 3 content" "$three_txt2" "three.txt still intact"

    local st
    st=$("$SYMPHONY_BIN" status --concert ejm1 --json)
    assert_jq_eq "$st" '.parked_tasks | length' "0" "neither task parked"
    assert_jq_eq "$st" '.open_discoveries | length' "0" "no discovery ticket created"
  )
}

test_issue5_eject_invalid_identities_inherited_stale_and_adopted() {
  local tmp repo1 wt1 repo2 wt2 repo3 wt3 dag plan
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  repo3="${tmp}/repo3"
  wt3="${tmp}/wt3"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  # 1. Merge inherited from another train (train a -> flip-train -> train b)
  setup_repo "$repo1"
  (
    cd -- "$repo1"
    "$SYMPHONY_BIN" init --concert ejinv1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" >/dev/null
    local c1 w1 b1 m1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert ejinv1 --holder w1 --json)
    w1=$(jq -r '.worktree' <<<"$c1")
    b1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$w1" "one.txt" "v1" "implement #1"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert ejinv1 --issue 1 --branch "$b1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")
    "$SYMPHONY_BIN" flip-train --concert ejinv1 --json >/dev/null

    local tb_wt="${wt1}/ejinv1/train-b"
    local tb_head state_b disc_b
    tb_head=$(git -C "$tb_wt" rev-parse HEAD)
    state_b=$(git rev-parse refs/symphony/concerts/ejinv1/state)
    disc_b=$(git rev-parse refs/symphony/concerts/ejinv1/discoveries)

    local rc_inh=0
    if "$SYMPHONY_BIN" eject --concert ejinv1 --train b --issue 1 --merge-sha "$sha1" --reason "wrong train" --json >/dev/null 2>&1; then
      rc_inh=0
    else
      rc_inh=$?
    fi
    assert_eq "1" "$rc_inh" "ejecting merge inherited from train a via train b must exit 1"
    local tb_head_after state_b_after disc_b_after
    tb_head_after=$(git -C "$tb_wt" rev-parse HEAD)
    state_b_after=$(git rev-parse refs/symphony/concerts/ejinv1/state)
    disc_b_after=$(git rev-parse refs/symphony/concerts/ejinv1/discoveries)
    assert_eq "$tb_head" "$tb_head_after" "train b HEAD unchanged"
    assert_eq "$state_b" "$state_b_after" "state ref unchanged"
    assert_eq "$disc_b" "$disc_b_after" "discoveries ref unchanged"
    assert_file_exists "${tb_wt}/one.txt" "true" "one.txt still present on train b"
  )

  # 2. Stale SHA after reboarding on the same train
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    "$SYMPHONY_BIN" init --concert ejinv2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" >/dev/null
    local c1 w1 b1 m1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert ejinv2 --holder w1 --json)
    w1=$(jq -r '.worktree' <<<"$c1")
    b1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$w1" "one.txt" "v1" "implement #1 v1"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert ejinv2 --issue 1 --branch "$b1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")

    "$SYMPHONY_BIN" eject --concert ejinv2 --train a --issue 1 --merge-sha "$sha1" --reason "first eject" >/dev/null
    "$SYMPHONY_BIN" unpark --concert ejinv2 --issue 1 --reason "retry" >/dev/null
    local c1b w1b b1b
    c1b=$("$SYMPHONY_BIN" claim-next --concert ejinv2 --holder w1 --json)
    w1b=$(jq -r '.worktree' <<<"$c1b")
    b1b=$(jq -r '.branch' <<<"$c1b")
    commit_file_in_wt "$w1b" "one-v2.txt" "v2" "implement #1 v2"
    "$SYMPHONY_BIN" merge-to-train --concert ejinv2 --issue 1 --branch "$b1b" >/dev/null

    local ta_wt="${wt2}/ejinv2/train-a"
    local ta_head state_s disc_s
    ta_head=$(git -C "$ta_wt" rev-parse HEAD)
    state_s=$(git rev-parse refs/symphony/concerts/ejinv2/state)
    disc_s=$(git rev-parse refs/symphony/concerts/ejinv2/discoveries)

    local rc_stale=0
    if "$SYMPHONY_BIN" eject --concert ejinv2 --train a --issue 1 --merge-sha "$sha1" --reason "stale sha" --json >/dev/null 2>&1; then
      rc_stale=0
    else
      rc_stale=$?
    fi
    assert_eq "1" "$rc_stale" "ejecting reboarded task with stale SHA must exit 1"
    local ta_head_after state_s_after disc_s_after
    ta_head_after=$(git -C "$ta_wt" rev-parse HEAD)
    state_s_after=$(git rev-parse refs/symphony/concerts/ejinv2/state)
    disc_s_after=$(git rev-parse refs/symphony/concerts/ejinv2/discoveries)
    assert_eq "$ta_head" "$ta_head_after" "train a HEAD unchanged on stale SHA"
    assert_eq "$state_s" "$state_s_after" "state unchanged on stale SHA"
    assert_eq "$disc_s" "$disc_s_after" "discoveries unchanged on stale SHA"
    assert_file_exists "${ta_wt}/one-v2.txt" "true" "v2 file still present"
  )

  # 3. Missing merge_sha in an adopted entry
  setup_repo "$repo3"
  (
    cd -- "$repo3"
    git checkout -q -b train/adopt-ej
    git checkout -q -b feat/adopted-1
    printf 'adopted #1\n' >adopted1.txt
    git add adopted1.txt
    git commit -qm "adopted #1"
    git checkout -q train/adopt-ej
    git merge --no-ff --no-edit -m "board adopted #1" feat/adopted-1 >/dev/null
    local adopted_merge_sha
    adopted_merge_sha=$(git rev-parse HEAD)
    git checkout -q main

    "$SYMPHONY_BIN" init --concert ejinv3 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt3" --adopt-train train/adopt-ej --boarded 1 >/dev/null

    local ta_wt="${wt3}/ejinv3/train-adopt-ej"
    local head_a state_a disc_a
    head_a=$(git -C "$ta_wt" rev-parse HEAD)
    state_a=$(git rev-parse refs/symphony/concerts/ejinv3/state)
    disc_a=$(git rev-parse refs/symphony/concerts/ejinv3/discoveries)

    local rc_ad=0
    if "$SYMPHONY_BIN" eject --concert ejinv3 --train adopt-ej --issue 1 --merge-sha "$adopted_merge_sha" --reason "adopted null sha" --json >/dev/null 2>&1; then
      rc_ad=0
    else
      rc_ad=$?
    fi
    assert_eq "1" "$rc_ad" "ejecting adopted entry with missing merge_sha must exit 1"
    local head_a_after state_a_after disc_a_after
    head_a_after=$(git -C "$ta_wt" rev-parse HEAD)
    state_a_after=$(git rev-parse refs/symphony/concerts/ejinv3/state)
    disc_a_after=$(git rev-parse refs/symphony/concerts/ejinv3/discoveries)
    assert_eq "$head_a" "$head_a_after" "adopted train HEAD unchanged"
    assert_eq "$state_a" "$state_a_after" "adopted state unchanged"
    assert_eq "$disc_a" "$disc_a_after" "adopted discoveries unchanged"
    assert_file_exists "${ta_wt}/adopted1.txt" "true" "adopted file untouched"
  )
}

test_issue5_eject_valid_pair_and_duplicate_retry() {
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
    "$SYMPHONY_BIN" init --concert ejok1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local c1 c3 wt1 wt3 br1 br3 m1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert ejok1 --holder w1 --json)
    c3=$("$SYMPHONY_BIN" claim-next --concert ejok1 --holder w2 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")

    commit_file_in_wt "$wt1" "one.txt" "task 1" "implement #1"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert ejok1 --issue 1 --branch "$br1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")

    commit_file_in_wt "$wt3" "three.txt" "task 3" "implement #3"
    "$SYMPHONY_BIN" merge-to-train --concert ejok1 --issue 3 --branch "$br3" >/dev/null

    local train_wt="${wt}/ejok1/train-a"
    local ej_out rev_sha head_after_eject
    assert_train_checkout_refused "$train_wt" train/ejok1/a eject --concert ejok1 --train a --issue 1 --merge-sha "$sha1" --reason "valid eject" --json
    ej_out=$("$SYMPHONY_BIN" eject --concert ejok1 --train a --issue 1 --merge-sha "${sha1:0:12}" --reason "valid eject" --json)
    rev_sha=$(jq -r '.revert_sha' <<<"$ej_out")
    local reverted_tip
    reverted_tip=$(git rev-parse refs/heads/train/ejok1/a)
    assert_eq "$rev_sha" "$reverted_tip" "recorded train received the revert"
    head_after_eject=$(git -C "$train_wt" rev-parse HEAD)
    assert_jq_eq "$ej_out" '.merge_sha' "$sha1" "short merge SHA resolved to full commit ID"
    assert_eq "$rev_sha" "$head_after_eject" "train HEAD moved to revert commit"
    assert_file_exists "${train_wt}/one.txt" "false" "one.txt reverted"
    assert_file_exists "${train_wt}/three.txt" "true" "three.txt preserved"

    local st
    st=$("$SYMPHONY_BIN" status --concert ejok1 --json)
    assert_jq_eq "$st" '.merged_tasks | join(",")' "example/demo#3" "#3 remains boarded"
    assert_jq_eq "$st" '.train_issues.a | map(.issue) | join(",")' "example/demo#3" "only #3 in train_issues.a"
    assert_jq_eq "$st" '.parked_tasks | has("example/demo#1")' "true" "#1 parked"
    assert_jq_eq "$st" '.open_discoveries | length' "1" "exactly one discovery ticket"
    assert_jq_eq "$st" '.ejected_tasks | length' "1" "one ejection history entry"
    assert_jq_eq "$st" '.ejected_tasks[0].merge_sha' "$sha1" "ejection history records full merge_sha"
    assert_jq_eq "$st" '.ejected_tasks[0].revert_sha' "$rev_sha" "ejection history records revert_sha"

    local state_after_eject disc_after_eject
    state_after_eject=$(git rev-parse refs/symphony/concerts/ejok1/state)
    disc_after_eject=$(git rev-parse refs/symphony/concerts/ejok1/discoveries)

    # Duplicate eject MUST be refused by ledger identity check before any revert or ticket creation.
    local dup_err="${tmp}/dup-eject.err" rc_dup=0
    if "$SYMPHONY_BIN" eject --concert ejok1 --train a --issue 1 --merge-sha "$sha1" --reason "duplicate" --json >/dev/null 2>"$dup_err"; then
      rc_dup=0
    else
      rc_dup=$?
    fi
    assert_eq "1" "$rc_dup" "duplicate eject exits 1"
    local dup_err_txt head_after_dup state_after_dup disc_after_dup
    dup_err_txt=$(cat -- "$dup_err")
    head_after_dup=$(git -C "$train_wt" rev-parse HEAD)
    state_after_dup=$(git rev-parse refs/symphony/concerts/ejok1/state)
    disc_after_dup=$(git rev-parse refs/symphony/concerts/ejok1/discoveries)
    assert_contains "$dup_err_txt" "no current boarding record" "duplicate eject rejected by ledger before revert"
    assert_eq "$rev_sha" "$head_after_dup" "no second revert on duplicate eject"
    assert_eq "$state_after_eject" "$state_after_dup" "state unchanged on duplicate eject"
    assert_eq "$disc_after_eject" "$disc_after_dup" "discoveries unchanged on duplicate eject"
  )
}

test_issue4_and_5_interrupted_boarding_recovery_and_verified_adopted_eject() {
  local tmp repo1 wt1 repo2 wt2 dag plan
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  # 1. Interrupted merge-to-train recovery: Git merge landed after intent ref was written,
  #    process crashed before state_ref was written -> retry verifies exact merge and completes!
  setup_repo "$repo1"
  (
    cd -- "$repo1"
    "$SYMPHONY_BIN" init --concert rec1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" >/dev/null
    local c1 w1 b1
    c1=$("$SYMPHONY_BIN" claim-next --concert rec1 --holder w1 --json)
    w1=$(jq -r '.worktree' <<<"$c1")
    b1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$w1" "rec1.txt" "interrupted work" "implement #1"

    local train_wt="${wt1}/rec1/train-a"
    local before_sha tip_sha msg landed_sha
    before_sha=$(git -C "$train_wt" rev-parse HEAD)
    tip_sha=$(git rev-parse "refs/heads/${b1}")
    msg="symphony(rec1): board example/demo#1 (${b1})"

    # Simulate exact crash state: pending-merge intent written + merge landed, state_ref untouched, claim still active.
    local intent_json blob tree commit
    intent_json=$(jq -n \
      --arg b "$b1" \
      --arg bef "$before_sha" \
      --arg tip "$tip_sha" \
      --arg msg "$msg" \
      '{schema_version:1,concert_id:"rec1",train:"a",train_branch:"train/rec1/a",issue:"example/demo#1",branch:$b,before_train_sha:$bef,task_tip_sha:$tip,merge_msg:$msg,created_at:"2026-12-28T00:00:00Z"}')
    blob=$(printf '%s\n' "$intent_json" | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    commit=$(git commit-tree "$tree" -m "pending merge intent")
    local pending_ref=refs/symphony/concerts/rec1/pending-merges/q/example/demo/1
    local stale refs_before refs_after rc=0 git_bin diagnostic
    git_bin=$(command -v git)
    git update-ref "$pending_ref" "$commit"

    # Reject unreadable evidence before merging an otherwise eligible task.
    mkdir "$tmp/payload-fault"
    cat >"$tmp/payload-fault/git" <<'GIT'
#!/usr/bin/env bash
if [[ $FAULT == replacement && $1 == update-ref && $2 == "$PENDING" ]]; then
  echo "injected replacement failure" >&2
  exit 128
fi
if [[ $FAULT != replacement && $FAULT != payload && $* == "rev-parse --verify --quiet $PENDING" ]]; then
  if [[ $FAULT == empty ]]; then exit 0; fi
  echo "injected $FAULT failure" >&2
  if [[ $FAULT == signal ]]; then kill -TERM "$$"; fi
  exit 128
fi
if [[ $FAULT == payload && $* == "show $PINNED:payload.json" ]]; then
  echo "injected payload failure" >&2
  exit 128
fi
exec "$REAL_GIT" "$@"
GIT
    chmod +x "$tmp/payload-fault/git"
    refs_before=$(git for-each-ref refs/heads refs/symphony)
    local fault
    for fault in lookup signal empty payload replacement; do
      rc=0
      diagnostic=$(PATH="$tmp/payload-fault:$PATH" REAL_GIT="$git_bin" PINNED="$commit" PENDING="$pending_ref" FAULT="$fault" \
        "$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json 2>&1) || rc=$?
      assert_eq 1 "$rc" "refuse failed $fault read"
      if [[ $fault == empty ]]; then
        assert_contains "$diagnostic" "empty object ID" "reject empty success output"
      else
        assert_contains "$diagnostic" "injected $fault failure" "preserve $fault error"
      fi
      refs_after=$(git for-each-ref refs/heads refs/symphony)
      assert_eq "$refs_before" "$refs_after" "failed $fault preserves all refs"
    done

    blob=$(printf '{' | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    stale=$(git commit-tree "$tree" -m "invalid intent")
    git update-ref "$pending_ref" "$stale" "$commit"
    refs_before=$(git for-each-ref refs/heads refs/symphony)
    rc=0
    "$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json >/dev/null 2>&1 || rc=$?
    assert_eq 1 "$rc" "refuse invalid pending intent"
    refs_after=$(git for-each-ref refs/heads refs/symphony)
    assert_eq "$refs_before" "$refs_after" "invalid intent preserves all refs"
    git update-ref "$pending_ref" "$commit" "$stale"

    # Mismatched evidence must also survive when the task has not merged.
    local field
    for field in concert_id train train_branch issue branch task_tip_sha before_train_sha merge_msg schema_version; do
      blob=$(jq --arg key "$field" '.[$key] = (if $key == "schema_version" then 2 else "other" end)' <<<"$intent_json" | git hash-object -w --stdin)
      tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
      stale=$(git commit-tree "$tree" -m "mismatched $field")
      git update-ref "$pending_ref" "$stale" "$commit"
      refs_before=$(git for-each-ref refs/heads refs/symphony)
      rc=0
      diagnostic=$("$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json 2>&1) || rc=$?
      assert_eq 1 "$rc" "refuse mismatched $field"
      assert_contains "$diagnostic" "pending merge" "identify mismatched $field"
      refs_after=$(git for-each-ref refs/heads refs/symphony)
      assert_eq "$refs_before" "$refs_after" "preserve mismatched $field"
      git update-ref "$pending_ref" "$commit" "$stale"
    done

    git -C "$train_wt" merge --no-ff --no-edit -m "$msg" "$b1" >/dev/null
    landed_sha=$(git -C "$train_wt" rev-parse HEAD)
    # A new task commit after the crash must not overwrite evidence of the
    # first merge. Keep the tree identical so cleanliness cannot mask the bug.
    local advanced
    advanced=$(git commit-tree "${tip_sha}^{tree}" -p "$tip_sha" -m "later worker commit")
    git update-ref "refs/heads/$b1" "$advanced" "$tip_sha"
    refs_before=$(git for-each-ref refs/heads refs/symphony)
    rc=0
    diagnostic=$("$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json 2>&1) || rc=$?
    assert_eq 1 "$rc" "refuse changed task tip after interrupted boarding"
    assert_contains "$diagnostic" "pending merge" "identify the unresolved intent"
    refs_after=$(git for-each-ref refs/heads refs/symphony)
    assert_eq "$refs_before" "$refs_after" "changed task preserves first merge and intent"
    git update-ref "refs/heads/$b1" "$tip_sha" "$advanced"
    rc=0
    blob=$(jq '.train_branch="another-train"' <<<"$intent_json" | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    stale=$(git commit-tree "$tree" -m "intent for another train branch")
    git update-ref "$pending_ref" "$stale" "$commit"
    refs_before=$(git for-each-ref refs/heads refs/symphony)
    "$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json >/dev/null 2>&1 || rc=$?
    assert_eq 1 "$rc" "refuse recovery for a different train branch"
    refs_after=$(git for-each-ref refs/heads refs/symphony)
    assert_eq "$refs_before" "$refs_after" "preserve mismatched intent and claims"
    git update-ref "$pending_ref" "$commit" "$stale"
    # Simulate a second candidate whose metadata Git cannot read. An unreadable
    # candidate cannot establish that the landed merge is unique.
    local alternate
    alternate=$(git commit-tree "${landed_sha}^{tree}" -p "$before_sha" -p "$tip_sha" -m "$msg" -m "second candidate")
    mkdir "$tmp/git-fault"
    cat >"$tmp/git-fault/git" <<'GIT'
#!/usr/bin/env bash
set -eu
case "$*" in
  "symbolic-ref --quiet --no-recurse HEAD") operation=head ;;
  "rev-list --merges "*)
    if [[ $3 != "$RANGE" ]]; then echo "unexpected recovery range $3" >&2; exit 128; fi
    operation=list
    if [[ $FAULT != list ]]; then
      printf '%s\n' "$OTHER"
    fi ;;
  "rev-list --parents -n 1 $OTHER") operation=parents ;;
  "show -s --format=%s $OTHER") operation=subject ;;
  *) operation=pass ;;
esac
if [[ $operation == "$FAULT" ]]; then
  echo "injected $FAULT failure" >&2
  exit 128
fi
exec "$REAL_GIT" "$@"
GIT
    chmod +x "$tmp/git-fault/git"
    refs_before=$(git for-each-ref refs/heads refs/symphony)
    for fault in parents subject head list ambiguous; do
      rc=0
      diagnostic=$(PATH="$tmp/git-fault:$PATH" REAL_GIT="$git_bin" FAULT="$fault" OTHER="$alternate" RANGE="$before_sha..$landed_sha" \
        "$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json 2>&1) || rc=$?
      refs_after=$(git for-each-ref refs/heads refs/symphony)
      assert_eq 1 "$rc" "fail closed on $fault recovery"
      if [[ $fault == ambiguous ]]; then
        assert_contains "$diagnostic" "Preserve both tips" "avoid further commits"
        assert_contains "$diagnostic" "escalate for reconciliation" "ambiguous recovery guidance"
      else
        assert_contains "$diagnostic" "injected $fault failure" "preserve Git diagnostic"
      fi
      assert_eq "$refs_before" "$refs_after" "preserve pending intent and claims on $fault recovery"
    done
    assert_train_checkout_refused "$train_wt" train/rec1/a merge-to-train --concert rec1 --issue 1 --branch "$b1" --json

    # Retry merge-to-train recovers the exact verified merge commit without creating a second merge!
    local m_rec rec_sha head_after
    m_rec=$("$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json)
    rec_sha=$(jq -r '.merge_sha' <<<"$m_rec")
    head_after=$(git -C "$train_wt" rev-parse HEAD)
    assert_eq "$landed_sha" "$rec_sha" "recovered exact previously landed merge SHA"
    assert_eq "$landed_sha" "$head_after" "no duplicate merge commit created"
    assert_jq_eq "$m_rec" '.newly_unlocked | map(.id) | join(",")' "example/demo#2" "downstream #2 unlocked on recovery"
    assert_ref_exists "refs/symphony/concerts/rec1/pending-merges/q/example/demo/1" "false" "pending-merge intent cleaned up"
    assert_ref_exists "refs/symphony/claims/q/example/demo/1" "false" "claim released after recovery"

    # A second retry still refuses with exit 1 and zero duplication.
    local rc_again=0
    if "$SYMPHONY_BIN" merge-to-train --concert rec1 --issue 1 --branch "$b1" --json >/dev/null 2>&1; then
      rc_again=0
    else
      rc_again=$?
    fi
    assert_eq "1" "$rc_again" "post-recovery retry exits 1"
  )

  # 2. Adopted train with verified --boarded <issue>=<merge_sha> supports coordinated eject!
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    git checkout -q -b train/adopt-ver
    git checkout -q -b feat/ad-1
    printf 'adopted verified #1\n' >ad1.txt
    git add ad1.txt
    git commit -qm "adopted #1"
    git checkout -q train/adopt-ver
    git merge --no-ff --no-edit -m "board adopted #1" feat/ad-1 >/dev/null
    local ad_sha
    ad_sha=$(git rev-parse HEAD)
    git checkout -q main

    "$SYMPHONY_BIN" init --concert adver --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --adopt-train train/adopt-ver --boarded "1=${ad_sha}" >/dev/null

    local ej_ad
    ej_ad=$("$SYMPHONY_BIN" eject --concert adver --train adopt-ver --issue 1 --merge-sha "$ad_sha" --reason "adopted regression" --json)
    assert_jq_eq "$ej_ad" '.merge_sha' "$ad_sha" "verified adopted entry ejected cleanly"
    assert_file_exists "${wt2}/adver/train-adopt-ver/ad1.txt" "false" "adopted file reverted"
  )
}

test_issue9_init_cas_failure_leaves_no_orphaned_train_and_allows_retry() {
  local tmp repo1 wt1 repo2 wt2 repo3 wt3 dag plan
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  repo3="${tmp}/repo3"
  wt3="${tmp}/wt3"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  # (a) CAS failure on first ref (dag) due to pre-existing stale dag ref.
  setup_repo "$repo1"
  (
    cd -- "$repo1"
    local head_sha
    head_sha=$(git rev-parse HEAD)
    git update-ref refs/symphony/concerts/casdag/dag "$head_sha"

    local err_file="${tmp}/casdag.err" rc=0
    if "$SYMPHONY_BIN" init --concert casdag --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --json >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "init must fail when dag CAS fails"
    local err_text
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "atomic CAS update failed" "dag CAS error reported"
    assert_ref_exists "refs/heads/train/casdag/a" "false" "no orphaned train branch after dag CAS failure"
    assert_path_exists "${wt1}/casdag/train-a" "false" "no orphaned train worktree after dag CAS failure"
    assert_ref_exists "refs/symphony/concerts/casdag/discoveries" "false" "discoveries ref not left behind"
    assert_ref_exists "refs/symphony/concerts/casdag/state" "false" "state ref not left behind"
    assert_ref_exists "refs/symphony/concerts/casdag/dag" "true" "pre-existing stale dag ref not deleted by rollback"

    # Clear failure condition and retry with the exact same concert ID.
    git update-ref -d refs/symphony/concerts/casdag/dag "$head_sha"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert casdag --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/casdag/a" "retry init succeeds with same concert id"
  )

  # (b) CAS failure on second ref (discoveries) rolls back newly created dag ref and leaves no train branch.
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    local head_sha
    head_sha=$(git rev-parse HEAD)
    git update-ref refs/symphony/concerts/casdisc/discoveries "$head_sha"

    local err_file="${tmp}/casdisc.err" rc=0
    if "$SYMPHONY_BIN" init --concert casdisc --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --json >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "init must fail when discoveries CAS fails"
    local err_text
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "atomic CAS update failed" "discoveries CAS error reported"
    assert_ref_exists "refs/heads/train/casdisc/a" "false" "no orphaned train branch after discoveries CAS failure"
    assert_path_exists "${wt2}/casdisc/train-a" "false" "no orphaned train worktree after discoveries CAS failure"
    assert_ref_exists "refs/symphony/concerts/casdisc/dag" "false" "newly created dag ref rolled back"
    assert_ref_exists "refs/symphony/concerts/casdisc/state" "false" "state ref not left behind"
    assert_ref_exists "refs/symphony/concerts/casdisc/discoveries" "true" "pre-existing stale discoveries ref not deleted by rollback"

    git update-ref -d refs/symphony/concerts/casdisc/discoveries "$head_sha"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert casdisc --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/casdisc/a" "retry init succeeds after discoveries rollback"
  )

  # (c) CAS failure on third ref (state) via git ref lock rolls back both dag and discoveries refs and leaves no train branch.
  setup_repo "$repo3"
  (
    cd -- "$repo3"
    mkdir -p -- ".git/refs/symphony/concerts/casstate"
    : >".git/refs/symphony/concerts/casstate/state.lock"

    local rc=0
    if "$SYMPHONY_BIN" init --concert casstate --dag-file "$dag" --plan-file "$plan" --worktrees "$wt3" --json >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "init must fail when state ref update fails"
    assert_ref_exists "refs/heads/train/casstate/a" "false" "no orphaned train branch after state CAS failure"
    assert_path_exists "${wt3}/casstate/train-a" "false" "no orphaned train worktree after state CAS failure"
    assert_ref_exists "refs/symphony/concerts/casstate/dag" "false" "dag ref rolled back on state failure"
    assert_ref_exists "refs/symphony/concerts/casstate/discoveries" "false" "discoveries ref rolled back on state failure"
    assert_ref_exists "refs/symphony/concerts/casstate/state" "false" "state ref absent"

    local doctor_out
    doctor_out=$(GIT_LOCKS_STORE=self git-locks doctor)
    assert_jq_eq "$doctor_out" '.healthy' "true" "git-locks remains healthy after failed init"

    rm -f -- ".git/refs/symphony/concerts/casstate/state.lock"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert casstate --dag-file "$dag" --plan-file "$plan" --worktrees "$wt3" --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/casstate/a" "retry init succeeds after state rollback"
  )
}

test_issue9_init_rollback_never_deletes_adopted_train_branch_or_worktree() {
  local tmp repo1 wt1 repo2 wt2 existing_wt dag plan
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  existing_wt="${tmp}/existing-wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  # (a) --adopt-train without an existing worktree: adopted branch survives CAS failure, no orphan worktree left.
  setup_repo "$repo1"
  (
    cd -- "$repo1"
    git checkout -q -b train/adopted
    printf 'adopted commit\n' >adopted.txt
    git add adopted.txt
    git commit -qm "adopted work"
    local adopted_sha
    adopted_sha=$(git rev-parse refs/heads/train/adopted)
    git checkout -q main

    local head_sha
    head_sha=$(git rev-parse HEAD)
    git update-ref refs/symphony/concerts/adfail1/discoveries "$head_sha"

    local rc=0
    if "$SYMPHONY_BIN" init --concert adfail1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --adopt-train train/adopted --json >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "adopt-train init fails on discoveries CAS conflict"
    assert_ref_exists "refs/heads/train/adopted" "true" "adopted train branch MUST NOT be deleted on rollback"
    local adopted_sha_after
    adopted_sha_after=$(git rev-parse refs/heads/train/adopted)
    assert_eq "$adopted_sha" "$adopted_sha_after" "adopted train branch SHA unchanged"
    assert_path_exists "${wt1}/adfail1/train-adopted" "false" "no orphaned adopt worktree left behind"
    assert_ref_exists "refs/symphony/concerts/adfail1/dag" "false" "dag ref rolled back on adopt-train failure"

    git update-ref -d refs/symphony/concerts/adfail1/discoveries "$head_sha"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert adfail1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --adopt-train train/adopted --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/adopted" "retry adopt-train init succeeds"
  )

  # (b) --adopt-train with a pre-existing worktree: both adopted branch and pre-existing worktree survive CAS failure.
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    git worktree add --quiet -b train/adopted-wt "$existing_wt" main
    commit_file_in_wt "$existing_wt" "keep.txt" "preserve me" "adopted wt commit"
    local adopted_sha
    adopted_sha=$(git rev-parse refs/heads/train/adopted-wt)

    local head_sha
    head_sha=$(git rev-parse HEAD)
    git update-ref refs/symphony/concerts/adfail2/discoveries "$head_sha"

    local rc=0
    if "$SYMPHONY_BIN" init --concert adfail2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --adopt-train train/adopted-wt --json >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "adopt-train with existing worktree fails on discoveries CAS conflict"
    assert_ref_exists "refs/heads/train/adopted-wt" "true" "adopted branch preserved"
    local adopted_sha_after
    adopted_sha_after=$(git rev-parse refs/heads/train/adopted-wt)
    assert_eq "$adopted_sha" "$adopted_sha_after" "adopted branch SHA unchanged"
    assert_file_exists "${existing_wt}/keep.txt" "true" "pre-existing worktree preserved untouched"
    assert_ref_exists "refs/symphony/concerts/adfail2/dag" "false" "dag ref rolled back"

    git update-ref -d refs/symphony/concerts/adfail2/discoveries "$head_sha"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert adfail2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --adopt-train train/adopted-wt --json)
    assert_jq_eq "$init_out" '.active_train.worktree' "$existing_wt" "retry reuses pre-existing worktree"
  )
}

test_issue9_init_worktree_failure_rolls_back_created_refs_and_preserves_existing_path() {
  local tmp repo1 wt1 repo2 wt2 dag plan
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  # (a) Fresh init where target worktree path already exists as a file.
  setup_repo "$repo1"
  (
    cd -- "$repo1"
    mkdir -p -- "${wt1}/wtfail"
    printf 'existing occupant\n' >"${wt1}/wtfail/train-a"

    local rc=0
    if "$SYMPHONY_BIN" init --concert wtfail --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --json >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    local failed="false"
    if ((rc != 0)); then failed="true"; fi
    assert_eq "true" "$failed" "init must fail when target worktree path is occupied"
    assert_ref_exists "refs/heads/train/wtfail/a" "false" "no orphaned train branch after worktree failure"
    assert_ref_exists "refs/symphony/concerts/wtfail/dag" "false" "dag ref rolled back after worktree failure"
    assert_ref_exists "refs/symphony/concerts/wtfail/discoveries" "false" "discoveries ref rolled back after worktree failure"
    assert_ref_exists "refs/symphony/concerts/wtfail/state" "false" "state ref rolled back after worktree failure"
    assert_file_exists "${wt1}/wtfail/train-a" "true" "pre-existing colliding file preserved"

    rm -f -- "${wt1}/wtfail/train-a"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert wtfail --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/wtfail/a" "retry init succeeds after clearing colliding path"
  )

  # (b) --adopt-train where target worktree path already exists as a file: adopted branch and refs handled safely.
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    git checkout -q -b train/adwtfail
    printf 'adopted file\n' >ad.txt
    git add ad.txt
    git commit -qm "adopted commit"
    local adopted_sha
    adopted_sha=$(git rev-parse refs/heads/train/adwtfail)
    git checkout -q main

    mkdir -p -- "${wt2}/adwtfail"
    printf 'occupant\n' >"${wt2}/adwtfail/train-adwtfail"

    local rc=0
    if "$SYMPHONY_BIN" init --concert adwtfail --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --adopt-train train/adwtfail --json >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    local failed="false"
    if ((rc != 0)); then failed="true"; fi
    assert_eq "true" "$failed" "adopt-train init must fail when target worktree path is occupied"
    assert_ref_exists "refs/heads/train/adwtfail" "true" "adopted branch MUST NOT be deleted after worktree failure"
    local adopted_sha_after
    adopted_sha_after=$(git rev-parse refs/heads/train/adwtfail)
    assert_eq "$adopted_sha" "$adopted_sha_after" "adopted branch SHA unchanged"
    assert_ref_exists "refs/symphony/concerts/adwtfail/dag" "false" "dag ref rolled back"
    assert_ref_exists "refs/symphony/concerts/adwtfail/discoveries" "false" "discoveries ref rolled back"
    assert_ref_exists "refs/symphony/concerts/adwtfail/state" "false" "state ref rolled back"
    assert_file_exists "${wt2}/adwtfail/train-adwtfail" "true" "pre-existing colliding file preserved"

    rm -f -- "${wt2}/adwtfail/train-adwtfail"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert adwtfail --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --adopt-train train/adwtfail --json)
    assert_jq_eq "$init_out" '.active_train.branch' "train/adwtfail" "retry adopt-train succeeds after clearing colliding path"
  )
}

test_issue13_mark_landed_verifies_base_ancestry() {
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
    "$SYMPHONY_BIN" init --concert anc1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --no-review-gate >/dev/null

    local c1 wt1 br1 b1 sha1 c3 wt3 br3 b3 sha3
    c1=$("$SYMPHONY_BIN" claim-next --concert anc1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "a.txt" "from a" "implement #1"
    b1=$("$SYMPHONY_BIN" merge-to-train --concert anc1 --issue 1 --branch "$br1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$b1")

    c3=$("$SYMPHONY_BIN" claim-next --concert anc1 --holder w2 --json)
    wt3=$(jq -r '.worktree' <<<"$c3")
    br3=$(jq -r '.branch' <<<"$c3")
    commit_file_in_wt "$wt3" "c.txt" "from c" "implement #3"
    b3=$("$SYMPHONY_BIN" merge-to-train --concert anc1 --issue 3 --branch "$br3" --json)
    sha3=$(jq -r '.merge_sha' <<<"$b3")

    "$SYMPHONY_BIN" flip-train --concert anc1 >/dev/null

    local st_before epoch_before state_oid_before
    st_before=$("$SYMPHONY_BIN" status --concert anc1 --json)
    epoch_before=$(jq -r '.epoch' <<<"$st_before")
    state_oid_before=$(git rev-parse refs/symphony/concerts/anc1/state)

    # 1. Unmerged train must fail closed with exit 1 naming both issues and SHAs, leaving state unchanged.
    local err_file="${tmp}/unmerged.err"
    local rc=0
    if "$SYMPHONY_BIN" mark-landed --concert anc1 --train a >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "unmerged train mark-landed must exit 1"
    local err_text
    err_text=$(cat -- "$err_file")
    local has_missing="false"
    if [[ $err_text == *"example/demo#1"* && $err_text == *"$sha1"* && $err_text == *"example/demo#3"* && $err_text == *"$sha3"* ]]; then
      has_missing="true"
    fi
    assert_eq "true" "$has_missing" "unmerged refusal must name missing issues and SHAs"

    local st_after state_oid_after
    st_after=$("$SYMPHONY_BIN" status --concert anc1 --json)
    state_oid_after=$(git rev-parse refs/symphony/concerts/anc1/state)
    assert_eq "$state_oid_before" "$state_oid_after" "state_ref unchanged after refused mark-landed"
    assert_jq_eq "$st_after" '.epoch' "$epoch_before" "epoch unchanged after refused mark-landed"
    assert_jq_eq "$st_after" '.in_flight_trains | length' "1" "in_flight_trains unchanged"
    assert_jq_eq "$st_after" '.landed_trains | length' "0" "landed_trains unchanged"

    # 2. Partial merge (only #1 merged, #3 missing) must still fail closed naming #3 and sha3.
    git merge --no-ff -m "partial land #1 only" "$sha1" >/dev/null
    rc=0
    if "$SYMPHONY_BIN" mark-landed --concert anc1 --train a >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "partially merged train must exit 1"
    err_text=$(cat -- "$err_file")
    local has_partial="false"
    if [[ $err_text == *"example/demo#3"* && $err_text == *"$sha3"* ]]; then
      has_partial="true"
    fi
    assert_eq "true" "$has_partial" "partial refusal must name missing #3 and sha3"

    # 3. Full merge to main succeeds with exit 0.
    git merge --no-ff -m "land train a" train/anc1/a >/dev/null
    local land_out
    land_out=$("$SYMPHONY_BIN" mark-landed --concert anc1 --train a --json)
    assert_jq_eq "$land_out" '.train' "a" "merged train marks landed"
  )
}

test_issue26_max_in_flight_trains_backpressure() {
  local tmp repo1 wt1 repo2 wt2 dag plan
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo1"
  setup_repo "$repo2"
  write_dag_fixture "$dag"
  write_plan_fixture "$plan"

  # 1. Invalid --max-in-flight-trains values fail closed with exit 2; default cap 1 refuses 2nd flip until mark-landed.
  (
    cd -- "$repo1"
    local bad rc_bad
    for bad in 0 -1 abc 01; do
      rc_bad=0
      if "$SYMPHONY_BIN" init --concert bpbad --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --max-in-flight-trains "$bad" >/dev/null 2>&1; then
        rc_bad=0
      else
        rc_bad=$?
      fi
      assert_eq "2" "$rc_bad" "init --max-in-flight-trains ${bad} must exit 2"
    done

    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert bp1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --no-review-gate --json)
    assert_jq_eq "$init_out" '.train_limits.max_in_flight_trains' "1" "default max_in_flight_trains is 1"

    local c1 wt_c1 br_c1 c3 wt_c3 br_c3
    c1=$("$SYMPHONY_BIN" claim-next --concert bp1 --holder w1 --json)
    wt_c1=$(jq -r '.worktree' <<<"$c1")
    br_c1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt_c1" "a.txt" "task 1" "implement #1"
    "$SYMPHONY_BIN" merge-to-train --concert bp1 --issue 1 --branch "$br_c1" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert bp1 >/dev/null

    c3=$("$SYMPHONY_BIN" claim-next --concert bp1 --holder w2 --json)
    wt_c3=$(jq -r '.worktree' <<<"$c3")
    br_c3=$(jq -r '.branch' <<<"$c3")
    commit_file_in_wt "$wt_c3" "c.txt" "task 3" "implement #3"
    "$SYMPHONY_BIN" merge-to-train --concert bp1 --issue 3 --branch "$br_c3" >/dev/null

    local br_before wt_before state_before st_before epoch_before
    br_before=$(git branch --list --format='%(refname:short) %(objectname)')
    wt_before=$(git worktree list --porcelain)
    state_before=$(git rev-parse refs/symphony/concerts/bp1/state)
    st_before=$("$SYMPHONY_BIN" status --concert bp1 --json)
    epoch_before=$(jq -r '.epoch' <<<"$st_before")

    local rc_cap=0 err_cap=""
    if err_cap=$("$SYMPHONY_BIN" flip-train --concert bp1 2>&1 >/dev/null); then
      rc_cap=0
    else
      rc_cap=$?
    fi
    local br_after wt_after state_after st_after epoch_after
    br_after=$(git branch --list --format='%(refname:short) %(objectname)')
    wt_after=$(git worktree list --porcelain)
    state_after=$(git rev-parse refs/symphony/concerts/bp1/state)
    st_after=$("$SYMPHONY_BIN" status --concert bp1 --json)
    epoch_after=$(jq -r '.epoch' <<<"$st_after")

    assert_eq "1" "$rc_cap" "second flip-train at cap 1 must exit 1"
    assert_contains "$err_cap" "max_in_flight_trains (1)" "error cites cap 1"
    assert_contains "$err_cap" "unlanded train(s): a" "error names unlanded train a"
    assert_eq "$br_before" "$br_after" "branches unchanged after backpressure refusal"
    assert_eq "$wt_before" "$wt_after" "worktrees unchanged after backpressure refusal"
    assert_eq "$state_before" "$state_after" "state ref unchanged after backpressure refusal"
    assert_eq "$epoch_before" "$epoch_after" "epoch unchanged after backpressure refusal"

    git merge --no-ff -m "land train a" train/bp1/a >/dev/null
    "$SYMPHONY_BIN" mark-landed --concert bp1 --train a >/dev/null

    local flip_c
    flip_c=$("$SYMPHONY_BIN" flip-train --concert bp1 --json)
    assert_jq_eq "$flip_c" '.active_train.slug' "c" "flip-train b -> c succeeds after landing a"
  )

  # 2. Custom --max-in-flight-trains 2 allows two unlanded trains and refuses the third naming both.
  (
    cd -- "$repo2"
    local init2
    init2=$("$SYMPHONY_BIN" init --concert bp2 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --max-in-flight-trains 2 --no-review-gate --json)
    assert_jq_eq "$init2" '.train_limits.max_in_flight_trains' "2" "custom max_in_flight_trains persisted"

    local c1 w1 b1 c3 w3 b3 c2 w2 b2
    c1=$("$SYMPHONY_BIN" claim-next --concert bp2 --holder w1 --json)
    w1=$(jq -r '.worktree' <<<"$c1")
    b1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$w1" "f1.txt" "1" "implement #1"
    "$SYMPHONY_BIN" merge-to-train --concert bp2 --issue 1 --branch "$b1" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert bp2 >/dev/null

    c3=$("$SYMPHONY_BIN" claim-next --concert bp2 --holder w2 --json)
    w3=$(jq -r '.worktree' <<<"$c3")
    b3=$(jq -r '.branch' <<<"$c3")
    commit_file_in_wt "$w3" "f3.txt" "3" "implement #3"
    "$SYMPHONY_BIN" merge-to-train --concert bp2 --issue 3 --branch "$b3" >/dev/null
    "$SYMPHONY_BIN" flip-train --concert bp2 >/dev/null

    c2=$("$SYMPHONY_BIN" claim-next --concert bp2 --holder w1 --json)
    w2=$(jq -r '.worktree' <<<"$c2")
    b2=$(jq -r '.branch' <<<"$c2")
    commit_file_in_wt "$w2" "f2.txt" "2" "implement #2"
    "$SYMPHONY_BIN" merge-to-train --concert bp2 --issue 2 --branch "$b2" >/dev/null

    local rc_cap2=0 err_cap2=""
    if err_cap2=$("$SYMPHONY_BIN" flip-train --concert bp2 2>&1 >/dev/null); then
      rc_cap2=0
    else
      rc_cap2=$?
    fi
    assert_eq "1" "$rc_cap2" "third flip-train at cap 2 must exit 1"
    assert_contains "$err_cap2" "unlanded train(s): a, b" "error names both unlanded trains a and b"

    git merge --no-ff -m "land train a" train/bp2/a >/dev/null
    "$SYMPHONY_BIN" mark-landed --concert bp2 --train a >/dev/null
    local flip_d
    flip_d=$("$SYMPHONY_BIN" flip-train --concert bp2 --json)
    assert_jq_eq "$flip_d" '.active_train.slug' "d" "flip-train c -> d succeeds once in_flight < 2"
  )
}

test_issue14_verify_cmd_pre_boarding_gate() {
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
    "$SYMPHONY_BIN" init --concert vgate1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --verify-cmd "test -f ok.txt" >/dev/null

    local state_json
    state_json=$(git show refs/symphony/concerts/vgate1/state:payload.json)
    assert_jq_eq "$state_json" '.verify_cmd' "test -f ok.txt" "verify_cmd persisted in concert state"

    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert vgate1 --holder w1 --json)
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt1" "other.txt" "not ready" "work without ok.txt"

    local train_before
    train_before=$(git rev-parse refs/heads/train/vgate1/a)

    # 1. Missing ok.txt -> verify_cmd fails, boarding refused with exit 1.
    local rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert vgate1 --issue 1 --branch "$br1" >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "failing verify_cmd must refuse boarding with exit 1"
    local train_after
    train_after=$(git rev-parse refs/heads/train/vgate1/a)
    assert_eq "$train_before" "$train_after" "train unchanged after verify failure"
    assert_ref_exists "refs/symphony/claims/q/example/demo/1" "true" "claim preserved after verify failure"

    # 2. Uncommitted ok.txt -> dirty task worktree refused with exit 1.
    printf 'uncommitted\n' >"${wt1}/ok.txt"
    rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert vgate1 --issue 1 --branch "$br1" >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "dirty task worktree must refuse boarding with exit 1"
    train_after=$(git rev-parse refs/heads/train/vgate1/a)
    assert_eq "$train_before" "$train_after" "train unchanged after dirty refusal"

    # 3. Committed ok.txt -> verify_cmd passes and boarding succeeds.
    git -C "$wt1" add -- ok.txt
    git -C "$wt1" commit -qm "commit ok.txt"
    local merge_out
    merge_out=$("$SYMPHONY_BIN" merge-to-train --concert vgate1 --issue 1 --branch "$br1" --json)
    assert_jq_eq "$merge_out" '.issue' "example/demo#1" "passing verify_cmd boards issue #1"
  )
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
run_test test_worktree_removal_succeeds_from_inside_the_removed_worktree
run_test test_missing_git_locks_fails_with_clear_install_hint
run_test test_bad_arguments_fail_closed
run_test test_issue4_noop_merge_equal_tips_and_uncommitted_edits_preserved
run_test test_issue4_noop_merge_strict_ancestor_cannot_inherit_other_task_sha
run_test test_issue4_genuine_merge_parents_and_retry_no_duplicate
run_test test_issue5_eject_swapped_pair_refused_in_both_directions
run_test test_issue5_eject_invalid_identities_inherited_stale_and_adopted
run_test test_issue5_eject_valid_pair_and_duplicate_retry
run_test test_issue4_and_5_interrupted_boarding_recovery_and_verified_adopted_eject
run_test test_issue9_init_cas_failure_leaves_no_orphaned_train_and_allows_retry
run_test test_issue9_init_rollback_never_deletes_adopted_train_branch_or_worktree
run_test test_issue9_init_worktree_failure_rolls_back_created_refs_and_preserves_existing_path
run_test test_issue13_mark_landed_verifies_base_ancestry
run_test test_issue14_verify_cmd_pre_boarding_gate
run_test test_issue26_max_in_flight_trains_backpressure

finish_suite "test_symphony.sh"
