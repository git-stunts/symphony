#!/usr/bin/env bash
# Regression & integration tests for Issue #1:
# Ejecting a prerequisite must hold impacted merged and claimed descendants,
# prevent premature downstream unlocks through stale boarded tasks, survive resume,
# and unlock cleanly once prerequisites are restored and impacted work is reconciled.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

write_chain_with_unrelated() {
  local dag_path=$1 plan_path=$2
  cat >"$dag_path" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "1111111111111111111111111111111111111111111111111111111111111111",
  "source": { "repository": "example/chain", "roots": [] },
  "nodes": [
    { "id": "example/chain#1", "title": "Task A", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#2", "title": "Task B", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#3", "title": "Task C", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/chain#9", "title": "Unrelated U", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "reduced": [
      { "from": "example/chain#1", "to": "example/chain#2" },
      { "from": "example/chain#2", "to": "example/chain#3" }
    ],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/chain#1", "example/chain#9"],
  "critical_path": ["example/chain#1", "example/chain#2", "example/chain#3"]
}
EOF
  cat >"$plan_path" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01EJPLAN000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"1111111111111111111111111111111111111111111111111111111111111111"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01EJPLAN000000000000000001","rank":1,"wave":0,"id":"example/chain#1","title":"Task A","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01EJPLAN000000000000000001","rank":2,"wave":0,"id":"example/chain#9","title":"Unrelated U","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01EJPLAN000000000000000001","wave":1,"id":"example/chain#2","title":"Task B","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000004,"seq":5,"run":"01EJPLAN000000000000000001","wave":2,"id":"example/chain#3","title":"Task C","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000005,"seq":6,"run":"01EJPLAN000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF
}

write_long_chain_with_join() {
  local dag_path=$1 plan_path=$2
  # A(#1) -> B(#2) -> C(#3) -> D(#4), plus independent join X(#5) -> D(#4)
  cat >"$dag_path" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "2222222222222222222222222222222222222222222222222222222222222222",
  "source": { "repository": "example/join", "roots": [] },
  "nodes": [
    { "id": "example/join#1", "title": "Task A", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/join#2", "title": "Task B", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/join#3", "title": "Task C", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/join#4", "title": "Task D", "url": null, "state": "blocked", "status": "open", "wave": 3, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/join#5", "title": "Independent X", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/join#1", "to": "example/join#2" },
      { "from": "example/join#2", "to": "example/join#3" },
      { "from": "example/join#3", "to": "example/join#4" },
      { "from": "example/join#5", "to": "example/join#4" }
    ],
    "reduced": [
      { "from": "example/join#1", "to": "example/join#2" },
      { "from": "example/join#2", "to": "example/join#3" },
      { "from": "example/join#3", "to": "example/join#4" },
      { "from": "example/join#5", "to": "example/join#4" }
    ],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/join#1", "example/join#5"],
  "critical_path": ["example/join#1", "example/join#2", "example/join#3", "example/join#4"]
}
EOF
  cat >"$plan_path" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01JOINPLAN0000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"2222222222222222222222222222222222222222222222222222222222222222"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01JOINPLAN0000000000000001","rank":1,"wave":0,"id":"example/join#1","title":"Task A","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01JOINPLAN0000000000000001","rank":2,"wave":0,"id":"example/join#5","title":"Independent X","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01JOINPLAN0000000000000001","wave":1,"id":"example/join#2","title":"Task B","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000004,"seq":5,"run":"01JOINPLAN0000000000000001","wave":2,"id":"example/join#3","title":"Task C","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000005,"seq":6,"run":"01JOINPLAN0000000000000001","wave":3,"id":"example/join#4","title":"Task D","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000006,"seq":7,"run":"01JOINPLAN0000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF
}

test_issue1_three_node_regression_probe() {
  local tmp repo1 wt1 repo2 wt2 dag
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  dag="${tmp}/probe.json"
  setup_repo "$repo1"
  setup_repo "$repo2"
  printf '%s\n' '{"nodes":[{"id":"x/y#1"},{"id":"x/y#2"},{"id":"x/y#3"}],"edges":{"declared":[{"from":"x/y#1","to":"x/y#2"},{"from":"x/y#2","to":"x/y#3"}]}}' >"$dag"

  (
    cd -- "$repo1"
    "$SYMPHONY_BIN" init --concert pr1 --dag-file "$dag" --allow-unadmitted-dag --worktrees "$wt1" >/dev/null
    "$SYMPHONY_BIN" claim-next --concert pr1 --holder w1 >/dev/null
    "$SYMPHONY_BIN" park --concert pr1 --issue x/y#1 --kind blocked --reason "probe A parked" >/dev/null
    local f_pend_json f_pending
    f_pend_json=$("$SYMPHONY_BIN" frontier --concert pr1 --json)
    f_pending=$(jq -c 'map(.id)' <<<"$f_pend_json")
    assert_eq '[]' "$f_pending" "frontier empty when A parked and B pending"
  )

  (
    cd -- "$repo2"
    "$SYMPHONY_BIN" init --concert pr2 --dag-file "$dag" --allow-unadmitted-dag --worktrees "$wt2" >/dev/null
    local c1 wt_1 br_1 m1 sha1 c2 wt_2 br_2 ej impact f_brd_json f_boarded
    c1=$("$SYMPHONY_BIN" claim-next --concert pr2 --holder w1 --json)
    wt_1=$(jq -r '.worktree' <<<"$c1")
    br_1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt_1" "a.txt" "A" "implement A"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert pr2 --issue x/y#1 --branch "$br_1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")

    "$SYMPHONY_BIN" flip-train --concert pr2 >/dev/null
    c2=$("$SYMPHONY_BIN" claim-next --concert pr2 --holder w1 --json)
    wt_2=$(jq -r '.worktree' <<<"$c2")
    br_2=$(jq -r '.branch' <<<"$c2")
    commit_file_in_wt "$wt_2" "b.txt" "B" "implement B"
    "$SYMPHONY_BIN" merge-to-train --concert pr2 --issue x/y#2 --branch "$br_2" >/dev/null

    ej=$("$SYMPHONY_BIN" eject --concert pr2 --train a --issue x/y#1 --merge-sha "$sha1" --reason "probe eject" --json)
    impact=$(jq -c '.impacted_merged' <<<"$ej")
    assert_eq '["x/y#2"]' "$impact" "impact analysis identifies B"

    f_brd_json=$("$SYMPHONY_BIN" frontier --concert pr2 --json)
    f_boarded=$(jq -c 'map(.id)' <<<"$f_brd_json")
    assert_eq '[]' "$f_boarded" "frontier empty when A parked and B still boarded"
  )
}

test_issue1_board_ab_eject_a_blocks_c_while_unrelated_proceeds() {
  local tmp repo wt dag plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo"
  write_chain_with_unrelated "$dag" "$plan"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert ejc1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    # Board A (#1)
    local ca wta bra ma shaa
    ca=$("$SYMPHONY_BIN" claim-next --concert ejc1 --holder w1 --json)
    assert_jq_eq "$ca" '.issue' "example/chain#1" "claim A"
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A v1" "implement A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert ejc1 --issue example/chain#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    # Claim U (#9) or B (#2) — rank 2 puts U ahead of Wave 1 B, so park or let's claim both, merge B!
    local cu cb wtb brb
    cu=$("$SYMPHONY_BIN" claim-next --concert ejc1 --holder w2 --json)
    assert_jq_eq "$cu" '.issue' "example/chain#9" "claim U temporarily to reach B"
    cb=$("$SYMPHONY_BIN" claim-next --concert ejc1 --holder w1 --json)
    assert_jq_eq "$cb" '.issue' "example/chain#2" "claim B"
    # Release U so it remains ready unrelated work on the frontier after ejection!
    "$SYMPHONY_BIN" reclaim --concert ejc1 --issue example/chain#9 --reason "leave unrelated ready" >/dev/null

    wtb=$(jq -r '.worktree' <<<"$cb")
    brb=$(jq -r '.branch' <<<"$cb")
    commit_file_in_wt "$wtb" "b.txt" "B v1" "implement B"
    "$SYMPHONY_BIN" flip-train --concert ejc1 >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert ejc1 --issue example/chain#2 --branch "$brb" >/dev/null

    # Eject A cleanly while B is still boarded and C is pending.
    local ej_out
    ej_out=$("$SYMPHONY_BIN" eject --concert ejc1 --train a --issue example/chain#1 --merge-sha "$shaa" --reason "A regressed" --json)
    assert_jq_eq "$ej_out" '.impacted_merged | join(",")' "example/chain#2" "B recorded in impacted_merged"
    assert_jq_eq "$ej_out" '.ejection_holds | has("example/chain#2")' "true" "ejection hold recorded for B"

    # Before any conductor intervention: frontier MUST exclude C while keeping unrelated U!
    local f_after
    f_after=$("$SYMPHONY_BIN" frontier --concert ejc1 --json)
    assert_jq_eq "$f_after" 'map(.id) | join(",")' "example/chain#9" "only unrelated U is on frontier, not C"

    # claim-next claims U, then refuses to claim C.
    local c_unrel
    c_unrel=$("$SYMPHONY_BIN" claim-next --concert ejc1 --holder w3 --json)
    assert_jq_eq "$c_unrel" '.issue' "example/chain#9" "unrelated U remains claimable"

    local rc=0
    if "$SYMPHONY_BIN" claim-next --concert ejc1 --holder w4 >/dev/null 2>&1; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "claim-next must refuse C while A is ejected and B is held"
  )
}

test_issue1_held_downstream_claim_cannot_board_and_survives_resume() {
  local tmp repo wt dag plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo"
  write_chain_with_unrelated "$dag" "$plan"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert ejh1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    # Board A (#1)
    local ca wta bra ma shaa
    ca=$("$SYMPHONY_BIN" claim-next --concert ejh1 --holder w1 --json)
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A v1" "implement A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert ejh1 --issue example/chain#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    # Board U (#9) so B (#2) is top, then board B (#2) so C (#3) is claimed BEFORE ejection.
    local cu wtu bru
    cu=$("$SYMPHONY_BIN" claim-next --concert ejh1 --holder w2 --json)
    wtu=$(jq -r '.worktree' <<<"$cu")
    bru=$(jq -r '.branch' <<<"$cu")
    commit_file_in_wt "$wtu" "u.txt" "U" "implement U"
    "$SYMPHONY_BIN" merge-to-train --concert ejh1 --issue example/chain#9 --branch "$bru" >/dev/null

    local cb wtb brb
    cb=$("$SYMPHONY_BIN" claim-next --concert ejh1 --holder w1 --json)
    wtb=$(jq -r '.worktree' <<<"$cb")
    brb=$(jq -r '.branch' <<<"$cb")
    commit_file_in_wt "$wtb" "b.txt" "B v1" "implement B"
    "$SYMPHONY_BIN" flip-train --concert ejh1 >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert ejh1 --issue example/chain#2 --branch "$brb" >/dev/null

    # Worker claims C (#3) and commits work BEFORE A is ejected.
    local cc wtc brc
    cc=$("$SYMPHONY_BIN" claim-next --concert ejh1 --holder w3 --json)
    assert_jq_eq "$cc" '.issue' "example/chain#3" "worker claims C before ejection"
    wtc=$(jq -r '.worktree' <<<"$cc")
    brc=$(jq -r '.branch' <<<"$cc")
    commit_file_in_wt "$wtc" "c.txt" "C built on stale A" "implement C"

    # Eject A -> reports both B (merged) and C (claimed) and records holds for both.
    local ej_out
    ej_out=$("$SYMPHONY_BIN" eject --concert ejh1 --train a --issue example/chain#1 --merge-sha "$shaa" --reason "A failed CI" --json)
    assert_jq_eq "$ej_out" '.impacted_merged | join(",")' "example/chain#2" "impacted_merged includes B"
    assert_jq_eq "$ej_out" '.impacted_claimed | join(",")' "example/chain#3" "impacted_claimed includes C"

    # Worker holding C tries to board stale work -> MUST refuse, preserve work, and surface hold reason.
    local err_file="${tmp}/board-c.err" err_text="" rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert ejh1 --issue example/chain#3 --branch "$brc" >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "merge-to-train must refuse held downstream claim C"
    err_text=$(cat -- "$err_file")
    assert_contains "$err_text" "ejection hold" "refusal names ejection hold"
    assert_contains "$err_text" "example/chain#1" "refusal names ejected prerequisite A"
    assert_ref_exists "refs/symphony/claims/q/example/chain/3" "true" "claim for C preserved"
    assert_file_exists "${wtc}/c.txt" "true" "worker commit/worktree for C preserved"
    assert_file_exists "${wt}/ejh1/train-a/c.txt" "false" "stale C not merged onto train"

    # Hold must survive resume even after train worktree is wiped.
    rm -rf -- "${wt}/ejh1/train-a"
    local res_out
    res_out=$("$SYMPHONY_BIN" resume --concert ejh1 --json)
    assert_jq_eq "$res_out" '.ejection_holds | has("example/chain#2")' "true" "B hold survives resume"
    assert_jq_eq "$res_out" '.ejection_holds | has("example/chain#3")' "true" "C hold survives resume"
    assert_jq_eq "$res_out" '.active_claims[] | select(.issue == "example/chain#3") | .ejection_hold != null' "true" "resume annotates held claim C"

    local rc2=0
    if "$SYMPHONY_BIN" merge-to-train --concert ejh1 --issue example/chain#3 --branch "$brc" >/dev/null 2>&1; then rc2=0; else rc2=$?; fi
    assert_eq "1" "$rc2" "merge-to-train still refuses C after resume"
  )
}

test_issue1_longer_chain_and_join_restore_reconcile_without_duplicate_claims() {
  local tmp repo wt dag plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo"
  write_long_chain_with_join "$dag" "$plan"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert ejl1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --max-in-flight-trains 2 >/dev/null

    # Board A (#1), hold X (#5) aside temporarily so we can board B (#2) and C (#3).
    local ca wta bra ma shaa
    ca=$("$SYMPHONY_BIN" claim-next --concert ejl1 --holder w1 --json)
    assert_jq_eq "$ca" '.issue' "example/join#1" "claim A"
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A v1" "implement A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert ejl1 --issue example/join#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    # Claim X (#5) temporarily, claim B (#2), release X (#5) so X stays open during ejection.
    "$SYMPHONY_BIN" claim-next --concert ejl1 --holder w2 >/dev/null
    local cb wtb brb
    cb=$("$SYMPHONY_BIN" claim-next --concert ejl1 --holder w1 --json)
    assert_jq_eq "$cb" '.issue' "example/join#2" "claim B"
    wtb=$(jq -r '.worktree' <<<"$cb")
    brb=$(jq -r '.branch' <<<"$cb")
    commit_file_in_wt "$wtb" "b.txt" "B v1" "implement B"
    "$SYMPHONY_BIN" flip-train --concert ejl1 >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert ejl1 --issue example/join#2 --branch "$brb" >/dev/null

    local cc wtc brc
    cc=$("$SYMPHONY_BIN" claim-next --concert ejl1 --holder w1 --json)
    assert_jq_eq "$cc" '.issue' "example/join#3" "claim C"
    wtc=$(jq -r '.worktree' <<<"$cc")
    brc=$(jq -r '.branch' <<<"$cc")
    commit_file_in_wt "$wtc" "c.txt" "C v1" "implement C"
    "$SYMPHONY_BIN" flip-train --concert ejl1 >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert ejl1 --issue example/join#3 --branch "$brc" >/dev/null

    # Release X (#5) so X is still an independent open prerequisite of join D (#4).
    "$SYMPHONY_BIN" reclaim --concert ejl1 --issue example/join#5 --reason "test join" >/dev/null

    # Eject A (#1) -> both B (#2) and C (#3) are impacted_merged and held!
    local ej_out
    ej_out=$("$SYMPHONY_BIN" eject --concert ejl1 --train a --issue example/join#1 --merge-sha "$shaa" --reason "A broken" --json)
    assert_jq_eq "$ej_out" '.impacted_merged | sort | join(",")' "example/join#2,example/join#3" "B and C both impacted_merged"

    # Independent prerequisite X (#5) remains claimable and boardable.
    local cx wtx brx
    cx=$("$SYMPHONY_BIN" claim-next --concert ejl1 --holder w2 --json)
    assert_jq_eq "$cx" '.issue' "example/join#5" "independent join prerequisite X claimable"
    wtx=$(jq -r '.worktree' <<<"$cx")
    brx=$(jq -r '.branch' <<<"$cx")
    commit_file_in_wt "$wtx" "x.txt" "X ok" "implement X"
    "$SYMPHONY_BIN" merge-to-train --concert ejl1 --issue example/join#5 --branch "$brx" >/dev/null

    # Even with X boarded and C in merged_tasks, D (#4) MUST NOT be on frontier!
    local f_blocked
    f_blocked=$("$SYMPHONY_BIN" frontier --concert ejl1 --json)
    assert_jq_eq "$f_blocked" 'length' "0" "D blocked while A ejected and B,C held"

    # Reconciling B while A is still parked MUST fail closed!
    local rc_early=0
    if "$SYMPHONY_BIN" reconcile --concert ejl1 --issue example/join#2 --reason "premature" >/dev/null 2>&1; then
      rc_early=0
    else
      rc_early=$?
    fi
    assert_eq "1" "$rc_early" "reconcile B refused while A is still unsatisfied"

    # Restore A: unpark, claim (resumes preserved branch), fix, and re-board onto train!
    "$SYMPHONY_BIN" unpark --concert ejl1 --issue example/join#1 --reason "fixed A" >/dev/null
    local ca2 wta2 bra2
    ca2=$("$SYMPHONY_BIN" claim-next --concert ejl1 --holder w1 --json)
    assert_jq_eq "$ca2" '.issue' "example/join#1" "re-claim A after unpark"
    wta2=$(jq -r '.worktree' <<<"$ca2")
    bra2=$(jq -r '.branch' <<<"$ca2")
    commit_file_in_wt "$wta2" "a-fix.txt" "A v2 fixed" "fix A"
    "$SYMPHONY_BIN" merge-to-train --concert ejl1 --issue example/join#1 --branch "$bra2" >/dev/null

    # A is restored, but B and C are NOT reconciled yet -> D MUST STILL NOT be claimable!
    local f_still_held
    f_still_held=$("$SYMPHONY_BIN" frontier --concert ejl1 --json)
    assert_jq_eq "$f_still_held" 'length' "0" "D still held before B and C are reconciled"

    # Reconciling C out of order (before B) MUST fail closed!
    local rc_ooo=0
    if "$SYMPHONY_BIN" reconcile --concert ejl1 --issue example/join#3 --reason "out of order" >/dev/null 2>&1; then
      rc_ooo=0
    else
      rc_ooo=$?
    fi
    assert_eq "1" "$rc_ooo" "reconcile C refused before B is reconciled"

    # Reconcile B first, then C -> D unlocks ONLY after C is reconciled!
    local rec_b rec_c
    rec_b=$("$SYMPHONY_BIN" reconcile --concert ejl1 --issue example/join#2 --reason "B revalidated against A v2" --json)
    assert_jq_eq "$rec_b" '.frontier_remaining' "0" "D still waits for C reconciliation"

    rec_c=$("$SYMPHONY_BIN" reconcile --concert ejl1 --issue example/join#3 --reason "C revalidated against B" --json)
    assert_jq_eq "$rec_c" '.newly_unlocked | map(.id) | join(",")' "example/join#4" "reconciling C unlocks D"

    # Competing workers race for D -> exactly 1 wins, zero duplicate claims.
    local out1="${tmp}/d1.json" out2="${tmp}/d2.json" pid1 pid2 r1=0 r2=0
    "$SYMPHONY_BIN" claim-next --concert ejl1 --holder w1 --json >"$out1" 2>/dev/null &
    pid1=$!
    "$SYMPHONY_BIN" claim-next --concert ejl1 --holder w2 --json >"$out2" 2>/dev/null &
    pid2=$!
    if wait "$pid1"; then r1=0; else r1=$?; fi
    if wait "$pid2"; then r2=0; else r2=$?; fi
    local wins=$(( (r1 == 0 ? 1 : 0) + (r2 == 0 ? 1 : 0) ))
    assert_eq "1" "$wins" "exactly one worker claims D with no duplicate claims"
  )
}

test_issue1_case_changed_refresh_keeps_hold_and_foreign_claim_not_written_as_local_hold() {
  local tmp repo wt dag plan dag_upper plan_upper
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  dag_upper="${tmp}/dag-upper.json"
  plan_upper="${tmp}/plan-upper.jsonl"
  setup_repo "$repo"
  write_chain_with_unrelated "$dag" "$plan"

  # Same graph with upper-cased repo slug (EXAMPLE/CHAIN#...) to verify case-insensitive ejection_holds!
  sed 's/example\/chain/EXAMPLE\/CHAIN/g' "$dag" >"$dag_upper"
  sed 's/example\/chain/EXAMPLE\/CHAIN/g' "$plan" >"$plan_upper"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert ejcase --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    # Board A (#1), U (#9), B (#2), then claim C (#3).
    local ca wta bra ma shaa
    ca=$("$SYMPHONY_BIN" claim-next --concert ejcase --holder w1 --json)
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A" "A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert ejcase --issue example/chain#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    local cu wtu bru
    cu=$("$SYMPHONY_BIN" claim-next --concert ejcase --holder w2 --json)
    wtu=$(jq -r '.worktree' <<<"$cu")
    bru=$(jq -r '.branch' <<<"$cu")
    commit_file_in_wt "$wtu" "u.txt" "U" "U"
    "$SYMPHONY_BIN" merge-to-train --concert ejcase --issue example/chain#9 --branch "$bru" >/dev/null

    local cb wtb brb
    cb=$("$SYMPHONY_BIN" claim-next --concert ejcase --holder w1 --json)
    wtb=$(jq -r '.worktree' <<<"$cb")
    brb=$(jq -r '.branch' <<<"$cb")
    commit_file_in_wt "$wtb" "b.txt" "B" "B"
    "$SYMPHONY_BIN" flip-train --concert ejcase >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert ejcase --issue example/chain#2 --branch "$brb" >/dev/null

    local cc wtc brc
    cc=$("$SYMPHONY_BIN" claim-next --concert ejcase --holder w3 --json)
    wtc=$(jq -r '.worktree' <<<"$cc")
    brc=$(jq -r '.branch' <<<"$cc")
    commit_file_in_wt "$wtc" "c.txt" "C" "C"

    # Eject A (#1) -> creates ejection_holds for lowercase example/chain#2 and example/chain#3.
    "$SYMPHONY_BIN" eject --concert ejcase --train a --issue example/chain#1 --merge-sha "$shaa" --reason "A bad" >/dev/null

    # Refresh DAG with uppercase repo casing EXAMPLE/CHAIN -> hold MUST still block C in merge-to-train!
    "$SYMPHONY_BIN" refresh-dag --concert ejcase --dag-file "$dag_upper" --plan-file "$plan_upper" >/dev/null

    local rc_hold=0
    if "$SYMPHONY_BIN" merge-to-train --concert ejcase --issue "EXAMPLE/CHAIN#3" --branch "$brc" >/dev/null 2>&1; then rc_hold=0; else rc_hold=$?; fi
    assert_eq "1" "$rc_hold" "case-changed refresh MUST NOT bypass ejection_holds in merge-to-train"

    # Restore A, then reconcile B and C using uppercase canonical IDs -> old lowercase hold keys MUST be cleared!
    "$SYMPHONY_BIN" unpark --concert ejcase --issue "EXAMPLE/CHAIN#1" >/dev/null
    local ca2 wta2 bra2
    ca2=$("$SYMPHONY_BIN" claim-next --concert ejcase --holder w1 --json)
    wta2=$(jq -r '.worktree' <<<"$ca2")
    bra2=$(jq -r '.branch' <<<"$ca2")
    commit_file_in_wt "$wta2" "a2.txt" "A fixed" "fix A"
    "$SYMPHONY_BIN" merge-to-train --concert ejcase --issue "EXAMPLE/CHAIN#1" --branch "$bra2" >/dev/null

    "$SYMPHONY_BIN" reconcile --concert ejcase --issue "EXAMPLE/CHAIN#2" --reason "B ok" >/dev/null
    "$SYMPHONY_BIN" reconcile --concert ejcase --issue "EXAMPLE/CHAIN#3" --reason "C ok" >/dev/null
    local st_after
    st_after=$("$SYMPHONY_BIN" status --concert ejcase --json)
    assert_jq_eq "$st_after" '.ejection_holds | length' "0" "normalized reconcile cleared lowercase ejection hold keys"

    # Foreign-concert claim on impacted task must be reported separately, not stored in local ejection_holds!
  )
  local repo2="${tmp}/repo2" wt2="${tmp}/wt2"
  setup_repo "$repo2"
  (
    cd -- "$repo2"
    "$SYMPHONY_BIN" init --concert ejfor --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" >/dev/null
    local fa wfa bfa mfa shafa
    fa=$("$SYMPHONY_BIN" claim-next --concert ejfor --holder w1 --json)
    wfa=$(jq -r '.worktree' <<<"$fa")
    bfa=$(jq -r '.branch' <<<"$fa")
    commit_file_in_wt "$wfa" "fa.txt" "A" "A"
    mfa=$("$SYMPHONY_BIN" merge-to-train --concert ejfor --issue example/chain#1 --branch "$bfa" --json)
    shafa=$(jq -r '.merge_sha' <<<"$mfa")

    # Seed a claim on example/chain#2 belonging to a DIFFERENT concert ("other-concert").
    local fblob ftree fcommit
    fblob=$(printf '{"issue":"example/chain#2","issue_num":2,"concert_id":"other-concert","holder":"ext"}\n' | git hash-object -w --stdin)
    ftree=$(printf '100644 blob %s\tpayload.json\n' "$fblob" | git mktree)
    fcommit=$(git commit-tree "$ftree" -m "foreign claim")
    git update-ref "refs/symphony/claims/q/example/chain/2" "$fcommit"

    local ejf
    ejf=$("$SYMPHONY_BIN" eject --concert ejfor --train a --issue example/chain#1 --merge-sha "$shafa" --reason "bad A" --json)
    assert_jq_eq "$ejf" '.impacted_foreign_claimed | join(",")' "example/chain#2" "foreign claim reported in impacted_foreign_claimed"
    assert_jq_eq "$ejf" '.ejection_holds | has("example/chain#2")' "false" "foreign claim not written into local ejection_holds"
  )
}

test_issue11_flip_train_refuses_empty_and_emptied_trains() {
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
  write_chain_with_unrelated "$dag" "$plan"

  (
    cd -- "$repo1"
    "$SYMPHONY_BIN" init --concert fgempty --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" >/dev/null

    local br_before wt_before state_before st_before epoch_before
    br_before=$(git branch --list --format='%(refname:short) %(objectname)')
    wt_before=$(git worktree list --porcelain)
    state_before=$(git rev-parse refs/symphony/concerts/fgempty/state)
    st_before=$("$SYMPHONY_BIN" status --concert fgempty --json)
    epoch_before=$(jq -r '.epoch' <<<"$st_before")

    local rc_empty=0 err_empty=""
    if err_empty=$("$SYMPHONY_BIN" flip-train --concert fgempty 2>&1 >/dev/null); then
      rc_empty=0
    else
      rc_empty=$?
    fi
    local br_after wt_after state_after st_after epoch_after
    br_after=$(git branch --list --format='%(refname:short) %(objectname)')
    wt_after=$(git worktree list --porcelain)
    state_after=$(git rev-parse refs/symphony/concerts/fgempty/state)
    st_after=$("$SYMPHONY_BIN" status --concert fgempty --json)
    epoch_after=$(jq -r '.epoch' <<<"$st_after")

    assert_eq "1" "$rc_empty" "flip-train on empty active train must exit 1"
    assert_contains "$err_empty" "empty" "empty flip-train stderr explains refusal"
    assert_eq "$br_before" "$br_after" "branches unchanged after empty flip-train"
    assert_eq "$wt_before" "$wt_after" "worktrees unchanged after empty flip-train"
    assert_eq "$state_before" "$state_after" "state ref unchanged after empty flip-train"
    assert_eq "$epoch_before" "$epoch_after" "epoch unchanged after empty flip-train"
    assert_path_exists "${wt1}/fgempty/train-b" "false" "train-b worktree not created"

    # Board #1 then eject #1 -> active train becomes empty again -> flip-train must refuse.
    local c1 wt_c1 br_c1 m1 sha1
    c1=$("$SYMPHONY_BIN" claim-next --concert fgempty --holder w1 --json)
    wt_c1=$(jq -r '.worktree' <<<"$c1")
    br_c1=$(jq -r '.branch' <<<"$c1")
    commit_file_in_wt "$wt_c1" "a.txt" "A" "implement A"
    m1=$("$SYMPHONY_BIN" merge-to-train --concert fgempty --issue example/chain#1 --branch "$br_c1" --json)
    sha1=$(jq -r '.merge_sha' <<<"$m1")
    "$SYMPHONY_BIN" eject --concert fgempty --train a --issue example/chain#1 --merge-sha "$sha1" --reason "eject A" >/dev/null

    local state_ej state_ej_after
    state_ej=$(git rev-parse refs/symphony/concerts/fgempty/state)
    local rc_ej=0
    if "$SYMPHONY_BIN" flip-train --concert fgempty >/dev/null 2>&1; then
      rc_ej=0
    else
      rc_ej=$?
    fi
    state_ej_after=$(git rev-parse refs/symphony/concerts/fgempty/state)
    assert_eq "1" "$rc_ej" "flip-train after ejecting all boarded issues must exit 1"
    assert_eq "$state_ej" "$state_ej_after" "state ref unchanged after emptied-train refusal"
    assert_ref_exists "refs/heads/train/fgempty/b" "false" "train b branch not created"
  )

  # Adopted train with --boarded issue is non-empty -> flip-train succeeds.
  (
    cd -- "$repo2"
    git checkout -q -b train/fgad/a
    commit_file_in_wt "$repo2" "ad.txt" "adopted" "adopted commit"
    git checkout -q main
    "$SYMPHONY_BIN" init --concert fgad --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --adopt-train train/fgad/a --boarded example/chain#1 >/dev/null

    local flip_ad
    flip_ad=$("$SYMPHONY_BIN" flip-train --concert fgad --json)
    assert_jq_eq "$flip_ad" '.active_train.slug' "b" "adopted train with --boarded flips cleanly"
  )
}

test_issue11_flip_train_refuses_held_boarded_tasks_and_unlocks_on_reconcile_or_eject() {
  local tmp repo1 wt1 repo2 wt2 repo3 wt3 dag plan dag_upper plan_upper
  tmp=$(make_temp_dir)
  repo1="${tmp}/repo1"
  wt1="${tmp}/wt1"
  repo2="${tmp}/repo2"
  wt2="${tmp}/wt2"
  repo3="${tmp}/repo3"
  wt3="${tmp}/wt3"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  dag_upper="${tmp}/dag-upper.json"
  plan_upper="${tmp}/plan-upper.jsonl"
  setup_repo "$repo1"
  setup_repo "$repo2"
  setup_repo "$repo3"
  write_chain_with_unrelated "$dag" "$plan"
  sed 's/example\/chain/EXAMPLE\/CHAIN/g' "$dag" >"$dag_upper"
  sed 's/example\/chain/EXAMPLE\/CHAIN/g' "$plan" >"$plan_upper"

  # 1. Held boarded task refuses flip-train (even across DAG case change); reconcile unblocks flip-train.
  (
    cd -- "$repo1"
    "$SYMPHONY_BIN" init --concert fgheld --dag-file "$dag" --plan-file "$plan" --worktrees "$wt1" --max-in-flight-trains 2 >/dev/null
    local ca wta bra ma shaa cu wtu bru cb wtb brb
    ca=$("$SYMPHONY_BIN" claim-next --concert fgheld --holder w1 --json)
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A" "A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert fgheld --issue example/chain#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    "$SYMPHONY_BIN" flip-train --concert fgheld >/dev/null

    cu=$("$SYMPHONY_BIN" claim-next --concert fgheld --holder w2 --json)
    wtu=$(jq -r '.worktree' <<<"$cu")
    bru=$(jq -r '.branch' <<<"$cu")
    commit_file_in_wt "$wtu" "u.txt" "U" "U"
    "$SYMPHONY_BIN" merge-to-train --concert fgheld --issue example/chain#9 --branch "$bru" >/dev/null

    cb=$("$SYMPHONY_BIN" claim-next --concert fgheld --holder w1 --json)
    wtb=$(jq -r '.worktree' <<<"$cb")
    brb=$(jq -r '.branch' <<<"$cb")
    commit_file_in_wt "$wtb" "b.txt" "B" "B"
    "$SYMPHONY_BIN" merge-to-train --concert fgheld --issue example/chain#2 --branch "$brb" >/dev/null

    "$SYMPHONY_BIN" eject --concert fgheld --train a --issue example/chain#1 --merge-sha "$shaa" --reason "A bad" >/dev/null

    local br_before wt_before state_before st_before epoch_before
    br_before=$(git branch --list --format='%(refname:short) %(objectname)')
    wt_before=$(git worktree list --porcelain)
    state_before=$(git rev-parse refs/symphony/concerts/fgheld/state)
    st_before=$("$SYMPHONY_BIN" status --concert fgheld --json)
    epoch_before=$(jq -r '.epoch' <<<"$st_before")

    local rc_held=0 err_held=""
    if err_held=$("$SYMPHONY_BIN" flip-train --concert fgheld 2>&1 >/dev/null); then
      rc_held=0
    else
      rc_held=$?
    fi
    local br_after wt_after state_after st_after epoch_after
    br_after=$(git branch --list --format='%(refname:short) %(objectname)')
    wt_after=$(git worktree list --porcelain)
    state_after=$(git rev-parse refs/symphony/concerts/fgheld/state)
    st_after=$("$SYMPHONY_BIN" status --concert fgheld --json)
    epoch_after=$(jq -r '.epoch' <<<"$st_after")

    assert_eq "1" "$rc_held" "flip-train with held boarded task must exit 1"
    assert_contains "$err_held" "example/chain#2" "error names held boarded issue"
    assert_eq "$br_before" "$br_after" "branches unchanged after held refusal"
    assert_eq "$wt_before" "$wt_after" "worktrees unchanged after held refusal"
    assert_eq "$state_before" "$state_after" "state ref unchanged after held refusal"
    assert_eq "$epoch_before" "$epoch_after" "epoch unchanged after held refusal"

    # Refresh DAG with uppercase casing, restore A, reconcile B -> flip-train succeeds.
    "$SYMPHONY_BIN" refresh-dag --concert fgheld --dag-file "$dag_upper" --plan-file "$plan_upper" >/dev/null
    "$SYMPHONY_BIN" unpark --concert fgheld --issue "EXAMPLE/CHAIN#1" >/dev/null
    local ca2 wta2 bra2
    ca2=$("$SYMPHONY_BIN" claim-next --concert fgheld --holder w1 --json)
    wta2=$(jq -r '.worktree' <<<"$ca2")
    bra2=$(jq -r '.branch' <<<"$ca2")
    commit_file_in_wt "$wta2" "a2.txt" "A fixed" "fix A"
    "$SYMPHONY_BIN" merge-to-train --concert fgheld --issue "EXAMPLE/CHAIN#1" --branch "$bra2" >/dev/null

    local rc_pre_rec=0
    if "$SYMPHONY_BIN" flip-train --concert fgheld >/dev/null 2>&1; then
      rc_pre_rec=0
    else
      rc_pre_rec=$?
    fi
    assert_eq "1" "$rc_pre_rec" "flip-train still refused before reconcile"

    "$SYMPHONY_BIN" reconcile --concert fgheld --issue "EXAMPLE/CHAIN#2" --reason "B verified" >/dev/null
    local flip_ok
    flip_ok=$("$SYMPHONY_BIN" flip-train --concert fgheld --json)
    assert_jq_eq "$flip_ok" '.active_train.slug' "c" "flip-train succeeds after reconcile"
  )

  # 2. Ejecting held descendant on a non-empty train allows flip-train.
  (
    cd -- "$repo2"
    "$SYMPHONY_BIN" init --concert fgejdesc --dag-file "$dag" --plan-file "$plan" --worktrees "$wt2" --max-in-flight-trains 2 >/dev/null
    local ca wta bra ma shaa cu wtu bru cb wtb brb mb shab
    ca=$("$SYMPHONY_BIN" claim-next --concert fgejdesc --holder w1 --json)
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A" "A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert fgejdesc --issue example/chain#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    "$SYMPHONY_BIN" flip-train --concert fgejdesc >/dev/null

    cu=$("$SYMPHONY_BIN" claim-next --concert fgejdesc --holder w2 --json)
    wtu=$(jq -r '.worktree' <<<"$cu")
    bru=$(jq -r '.branch' <<<"$cu")
    commit_file_in_wt "$wtu" "u.txt" "U" "U"
    "$SYMPHONY_BIN" merge-to-train --concert fgejdesc --issue example/chain#9 --branch "$bru" >/dev/null

    cb=$("$SYMPHONY_BIN" claim-next --concert fgejdesc --holder w1 --json)
    wtb=$(jq -r '.worktree' <<<"$cb")
    brb=$(jq -r '.branch' <<<"$cb")
    commit_file_in_wt "$wtb" "b.txt" "B" "B"
    mb=$("$SYMPHONY_BIN" merge-to-train --concert fgejdesc --issue example/chain#2 --branch "$brb" --json)
    shab=$(jq -r '.merge_sha' <<<"$mb")

    "$SYMPHONY_BIN" eject --concert fgejdesc --train a --issue example/chain#1 --merge-sha "$shaa" --reason "A bad" >/dev/null
    "$SYMPHONY_BIN" eject --concert fgejdesc --train b --issue example/chain#2 --merge-sha "$shab" --reason "drop B" >/dev/null

    local flip_ej
    flip_ej=$("$SYMPHONY_BIN" flip-train --concert fgejdesc --json)
    assert_jq_eq "$flip_ej" '.active_train.slug' "c" "flip-train succeeds after ejecting held descendant"
  )

  # 3. Hold on claimed-but-unboarded task does not block departure when boarded tasks are clean.
  (
    cd -- "$repo3"
    "$SYMPHONY_BIN" init --concert fgclm --dag-file "$dag" --plan-file "$plan" --worktrees "$wt3" >/dev/null
    local ca wta bra ma shaa cu wtu bru
    ca=$("$SYMPHONY_BIN" claim-next --concert fgclm --holder w1 --json)
    wta=$(jq -r '.worktree' <<<"$ca")
    bra=$(jq -r '.branch' <<<"$ca")
    commit_file_in_wt "$wta" "a.txt" "A" "A"
    ma=$("$SYMPHONY_BIN" merge-to-train --concert fgclm --issue example/chain#1 --branch "$bra" --json)
    shaa=$(jq -r '.merge_sha' <<<"$ma")

    cu=$("$SYMPHONY_BIN" claim-next --concert fgclm --holder w2 --json)
    wtu=$(jq -r '.worktree' <<<"$cu")
    bru=$(jq -r '.branch' <<<"$cu")
    commit_file_in_wt "$wtu" "u.txt" "U" "U"
    "$SYMPHONY_BIN" merge-to-train --concert fgclm --issue example/chain#9 --branch "$bru" >/dev/null

    "$SYMPHONY_BIN" claim-next --concert fgclm --holder w3 >/dev/null
    "$SYMPHONY_BIN" eject --concert fgclm --train a --issue example/chain#1 --merge-sha "$shaa" --reason "A bad" >/dev/null

    local flip_clm
    flip_clm=$("$SYMPHONY_BIN" flip-train --concert fgclm --json)
    assert_jq_eq "$flip_clm" '.active_train.slug' "b" "claimed-only hold does not block flip-train"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_issue1_three_node_regression_probe
run_test test_issue1_board_ab_eject_a_blocks_c_while_unrelated_proceeds
run_test test_issue1_held_downstream_claim_cannot_board_and_survives_resume
run_test test_issue1_longer_chain_and_join_restore_reconcile_without_duplicate_claims
run_test test_issue1_case_changed_refresh_keeps_hold_and_foreign_claim_not_written_as_local_hold
run_test test_issue11_flip_train_refuses_empty_and_emptied_trains
run_test test_issue11_flip_train_refuses_held_boarded_tasks_and_unlocks_on_reconcile_or_eject

finish_suite "test_ejection_holds.sh"
