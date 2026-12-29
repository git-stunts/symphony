#!/usr/bin/env bash
# Regression & integration tests for Issue #3:
# Enforce Taskalisk dispatch holds, exclusive .holds (exact + subtree prefix + host/ scope),
# capacity-limited .meters, concurrent claim admission without orphans, missing admission refusal,
# dynamic re-evaluation on release/merge, and both live planner and saved DAG+plan paths.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

# Writes a real Taskalisk dag.json (strictly matching taskalisk.dag v1.0.0 — NO holds/meters)
# and a companion Taskalisk plan NDJSON stream (with holds, meters, status_blocked, lifecycle_finding).
write_resource_scenario() {
  local dag_path=$1 plan_path=$2
  cat >"$dag_path" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "7777777777777777777777777777777777777777777777777777777777777777",
  "source": { "repository": "example/res", "roots": ["example/res#100"] },
  "nodes": [
    { "id": "example/res#1", "title": "GPU task 1", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#2", "title": "GPU task 2 (exact conflict)", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#3", "title": "GPU subtree task", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 3, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#4", "title": "Docs subtree parent", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 4, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#5", "title": "Docs subtree child", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 5, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#6", "title": "Meter heavy (gpu*2)", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 6, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#7", "title": "Meter light (gpu*1)", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 7, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#8", "title": "Unrelated task", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 8, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#9", "title": "Status blocked hold", "url": null, "state": "open", "status": "blocked", "wave": 0, "rank": 9, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#10", "title": "Lifecycle hold", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 10, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#11", "title": "Downstream GPU task", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/res#12", "title": "Downstream dispatch-held task", "url": null, "state": "blocked", "status": "blocked", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/res#1", "to": "example/res#11" },
      { "from": "example/res#1", "to": "example/res#12" }
    ],
    "reduced": [
      { "from": "example/res#1", "to": "example/res#11" },
      { "from": "example/res#1", "to": "example/res#12" }
    ],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/res#1","example/res#2","example/res#3","example/res#4","example/res#5","example/res#6","example/res#7","example/res#8","example/res#9","example/res#10"],
  "critical_path": ["example/res#1", "example/res#11"]
}
EOF
  cat >"$plan_path" <<EOF
{"_schema":{"id":"parley.run.bootstrap","version":"1.1.1"},"event":"run","t":1798470000000,"seq":0,"run":"01RESPLAN00000000000000001","tool":"taskalisk","v":"0.1.0","paths":{"receipt":"${plan_path}"}}
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000001,"seq":1,"run":"01RESPLAN00000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"7777777777777777777777777777777777777777777777777777777777777777","frontier":["example/res#1","example/res#2","example/res#3","example/res#4","example/res#5","example/res#6","example/res#7","example/res#8","example/res#9","example/res#10"],"batch":["example/res#1","example/res#4","example/res#6","example/res#8"]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":2,"run":"01RESPLAN00000000000000001","rank":1,"wave":0,"id":"example/res#1","title":"GPU task 1","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000003,"seq":3,"run":"01RESPLAN00000000000000001","rank":2,"wave":0,"id":"example/res#2","title":"GPU task 2 (exact conflict)","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000004,"seq":4,"run":"01RESPLAN00000000000000001","rank":3,"wave":0,"id":"example/res#3","title":"GPU subtree task","status":"open","holds":["device/gpu/0"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000005,"seq":5,"run":"01RESPLAN00000000000000001","rank":4,"wave":0,"id":"example/res#4","title":"Docs subtree parent","status":"open","holds":["docs/"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000006,"seq":6,"run":"01RESPLAN00000000000000001","rank":5,"wave":0,"id":"example/res#5","title":"Docs subtree child","status":"open","holds":["docs/plans"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000007,"seq":7,"run":"01RESPLAN00000000000000001","rank":6,"wave":0,"id":"example/res#6","title":"Meter heavy (gpu*2)","status":"open","holds":[],"meters":[{"name":"gpu","slots":2}],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000008,"seq":8,"run":"01RESPLAN00000000000000001","rank":7,"wave":0,"id":"example/res#7","title":"Meter light (gpu*1)","status":"open","holds":[],"meters":[{"name":"gpu","slots":1}],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000009,"seq":9,"run":"01RESPLAN00000000000000001","rank":8,"wave":0,"id":"example/res#8","title":"Unrelated task","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000010,"seq":10,"run":"01RESPLAN00000000000000001","rank":9,"wave":0,"id":"example/res#9","title":"Status blocked hold","status":"blocked","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000011,"seq":11,"run":"01RESPLAN00000000000000001","rank":10,"wave":0,"id":"example/res#10","title":"Lifecycle hold","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000012,"seq":12,"run":"01RESPLAN00000000000000001","wave":1,"id":"example/res#11","title":"Downstream GPU task","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000013,"seq":13,"run":"01RESPLAN00000000000000001","wave":1,"id":"example/res#12","title":"Downstream dispatch-held task","status":"blocked","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.lifecycle_finding","version":"1.0.0"},"event":"lifecycle_finding","t":1798470000014,"seq":14,"run":"01RESPLAN00000000000000001","repository":"example/res","rule":"L2","subject":"example/res#10","classification":"violation","withhold_dispatch":true,"evidence":{"reason":"open PR conflict"}}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000015,"seq":15,"run":"01RESPLAN00000000000000001","members":[],"skipped":[{"id":"example/res#2","reason":"holds conflict with example/res#1"},{"id":"example/res#7","reason":"semaphore gpu full"},{"id":"example/res#9","reason":"status is blocked"}],"semaphores_with_unknown_capacity_treated_as_1":[]}
{"_schema":{"id":"taskalisk.artifact","version":"1.0.0"},"event":"artifact","t":1798470000016,"seq":16,"run":"01RESPLAN00000000000000001","kind":"graph","path":"${dag_path}"}
{"_schema":{"id":"parley.end","version":"1.0.0"},"event":"end","t":1798470000017,"seq":17,"run":"01RESPLAN00000000000000001","status":0,"receipt":"${plan_path}","redacted":false}
EOF
}

test_issue3_minimal_probe_exclusive_hold() {
  local tmp repo wt dag
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/hold-dag.json"
  setup_repo "$repo"
  printf '%s\n' '{"nodes":[{"id":"x/y#1","holds":["device/gpu"]},{"id":"x/y#2","holds":["device/gpu"]}],"edges":{"declared":[]}}' >"$dag"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert holdprobe --dag-file "$dag" --allow-unadmitted-dag --worktrees "$wt" >/dev/null
    local blob tree commit
    blob=$(printf '{"issue":"x/y#1","issue_num":1,"concert_id":"holdprobe"}\n' | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    commit=$(git commit-tree "$tree" -m "claim x/y#1")
    git update-ref "refs/symphony/claims/q/x/y/1" "$commit"

    local f_json out
    f_json=$("$SYMPHONY_BIN" frontier --concert holdprobe --json)
    out=$(jq -c 'map(.id)' <<<"$f_json")
    assert_eq '[]' "$out" "exclusive device/gpu hold excludes conflicting task"
  )
}

test_issue3_live_taskalisk_planner_holds_subtree_meter_dispatch_holds_and_release() {
  local tmp repo wt dag plan fake_bin args_log
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  fake_bin="${tmp}/fakebin"
  args_log="${tmp}/taskalisk.args"
  mkdir -p -- "$fake_bin"
  setup_repo "$repo"
  write_resource_scenario "$dag" "$plan"

  # Faithfully simulate live `taskalisk plan` emitting Parley NDJSON + dag.json artifact.
  cat >"${fake_bin}/taskalisk" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" >"${args_log}"
cat -- "${plan}"
EOF
  chmod +x "${fake_bin}/taskalisk"

  (
    cd -- "$repo"
    PATH="${fake_bin}:${PATH}" "$SYMPHONY_BIN" init \
      --concert live1 \
      --roadmap "example/res#100" \
      --sem-capacity "gpu=2" \
      --worktrees "$wt" >/dev/null

    local recorded_args
    recorded_args=$(cat -- "$args_log")
    assert_contains "$recorded_args" "--sem-capacity gpu=2" "live init forwards --sem-capacity to taskalisk plan"

    # Claim 1: #1 (holds device/gpu) -> blocks #2 (exact) and #3 (subtree device/gpu/0).
    local c1 wt1 br1
    c1=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w1 --json)
    assert_jq_eq "$c1" '.issue' "example/res#1" "claim #1 (device/gpu)"
    assert_jq_eq "$c1" '.holds | join(",")' "device/gpu" "claim #1 stores reserved hold"
    wt1=$(jq -r '.worktree' <<<"$c1")
    br1=$(jq -r '.branch' <<<"$c1")

    # Claim 2: skips #2 and #3, claims #4 (holds docs/) -> blocks #5 (subtree docs/plans).
    local c4
    c4=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w2 --json)
    assert_jq_eq "$c4" '.issue' "example/res#4" "claim #4 skips GPU conflicts and reserves docs/"

    # Claim 3: skips #5 (docs/plans), claims #6 (meter gpu*2) -> blocks #7 (gpu*1, capacity 2).
    local c6
    c6=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w3 --json)
    assert_jq_eq "$c6" '.issue' "example/res#6" "claim #6 skips docs subtree and reserves gpu*2"

    # Claim 4: skips #7 (meter full), claims #8 (unrelated task proceeds!).
    local c8
    c8=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w4 --json)
    assert_jq_eq "$c8" '.issue' "example/res#8" "unrelated #8 proceeds alongside active holds and meters"

    # Claim 5: remaining ready tasks (#2,#3,#5,#7,#9,#10) are ALL withheld -> MUST fail with actionable reasons and 0 orphans!
    local ref_err="${tmp}/refuse.err" rc=0
    if "$SYMPHONY_BIN" claim-next --concert live1 --holder w5 >/dev/null 2>"$ref_err"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "claim-next refuses when all ready tasks are withheld"
    local err_txt
    err_txt=$(cat -- "$ref_err")
    assert_contains "$err_txt" "holds conflict" "refusal explains holds conflict"
    assert_contains "$err_txt" "meter gpu capacity exceeded" "refusal explains meter limit"
    assert_contains "$err_txt" "status_blocked" "refusal explains status_blocked hold"
    assert_contains "$err_txt" "lifecycle:L2:violation" "refusal explains lifecycle dispatch hold"

    local claim_count
    claim_count=$(git for-each-ref --format='%(refname)' "refs/symphony/claims/" | wc -l | tr -d ' ')
    assert_eq "4" "$claim_count" "no orphan claim refs created on refusal"

    # Boarding #1 releases device/gpu AND unlocks #11 (while #12 stays blocked by dispatch hold!).
    # Dynamic re-evaluation must NOT freeze the initial batch (so #2, which was in initial batch.skipped, IS now eligible!).
    commit_file_in_wt "$wt1" "gpu1.txt" "done" "implement #1"
    local m1
    m1=$("$SYMPHONY_BIN" merge-to-train --concert live1 --issue "example/res#1" --branch "$br1" --json)
    assert_jq_eq "$m1" '.newly_unlocked | map(.id) | index("example/res#2") != null' "true" "releasing device/gpu makes #2 eligible (not frozen)"
    assert_jq_eq "$m1" '.newly_unlocked | map(.id) | index("example/res#11") != null' "true" "boarding #1 unlocks downstream #11"
    assert_jq_eq "$m1" '.newly_unlocked | map(.id) | index("example/res#12") != null' "false" "downstream dispatch-held #12 stays withheld"

    # Claim #2 now that device/gpu was released!
    local c2
    c2=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w5 --json)
    assert_jq_eq "$c2" '.issue' "example/res#2" "#2 claimed after #1 released device/gpu"

    # Parking #4 releases docs/ -> #5 immediately becomes claimable!
    "$SYMPHONY_BIN" park --concert live1 --issue "example/res#4" --kind blocked --reason "waiting" >/dev/null
    local c5
    c5=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w6 --json)
    assert_jq_eq "$c5" '.issue' "example/res#5" "#5 claimed after parking #4 released docs/"

    # Reclaiming #6 releases gpu*2 -> both #6 and #7 immediately appear on the eligible frontier!
    "$SYMPHONY_BIN" reclaim --concert live1 --issue "example/res#6" --reason "released" >/dev/null
    local f_after_reclaim
    f_after_reclaim=$("$SYMPHONY_BIN" frontier --concert live1 --json)
    assert_jq_eq "$f_after_reclaim" 'map(.id) | index("example/res#7") != null' "true" "reclaiming #6 makes #7 eligible on frontier"

    # Re-claim and board #6 -> #7 is now claimed on the next claim-next!
    local c6_again wt6 br6
    c6_again=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w7 --json)
    assert_jq_eq "$c6_again" '.issue' "example/res#6" "re-claimed #6 (rank 6 ahead of #7)"
    wt6=$(jq -r '.worktree' <<<"$c6_again")
    br6=$(jq -r '.branch' <<<"$c6_again")
    commit_file_in_wt "$wt6" "meter6.txt" "done" "implement #6"
    "$SYMPHONY_BIN" merge-to-train --concert live1 --issue "example/res#6" --branch "$br6" >/dev/null

    local c7
    c7=$("$SYMPHONY_BIN" claim-next --concert live1 --holder w8 --json)
    assert_jq_eq "$c7" '.issue' "example/res#7" "#7 claimed after boarding #6 released gpu meter"
  )
}

test_issue3_concurrent_claims_enforce_exclusive_hold_with_no_orphans() {
  local tmp repo wt dag plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo"

  cat >"$dag" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "8888888888888888888888888888888888888888888888888888888888888888",
  "source": { "repository": "example/race", "roots": [] },
  "nodes": [
    { "id": "example/race#1", "title": "Device A", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/race#2", "title": "Device B", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["example/race#1", "example/race#2"],
  "critical_path": ["example/race#1"]
}
EOF
  cat >"$plan" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01RACE00000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"8888888888888888888888888888888888888888888888888888888888888888"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01RACE00000000000000000001","rank":1,"wave":0,"id":"example/race#1","title":"Device A","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01RACE00000000000000000001","rank":2,"wave":0,"id":"example/race#2","title":"Device B","status":"open","holds":["device/gpu"],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000003,"seq":4,"run":"01RACE00000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert race1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" >/dev/null

    local o1="${tmp}/o1.json" o2="${tmp}/o2.json" e1="${tmp}/e1.err" e2="${tmp}/e2.err"
    local p1 p2 r1=0 r2=0
    "$SYMPHONY_BIN" claim-next --concert race1 --holder w1 --json >"$o1" 2>"$e1" &
    p1=$!
    "$SYMPHONY_BIN" claim-next --concert race1 --holder w2 --json >"$o2" 2>"$e2" &
    p2=$!
    if wait "$p1"; then r1=0; else r1=$?; fi
    if wait "$p2"; then r2=0; else r2=$?; fi

    local wins=$(( (r1 == 0 ? 1 : 0) + (r2 == 0 ? 1 : 0) ))
    assert_eq "1" "$wins" "only one concurrent worker may acquire exclusive device/gpu"

    local claim_refs_count wt_count
    claim_refs_count=$(git for-each-ref --format='%(refname)' "refs/symphony/claims/" | wc -l | tr -d ' ')
    assert_eq "1" "$claim_refs_count" "refused concurrent claim leaves zero orphan claim refs"
    # Worktrees under wt/race1 should be exactly train-a + 1 task worktree = 2 directories.
    wt_count=$(find "${wt}/race1" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')
    assert_eq "2" "$wt_count" "refused concurrent claim leaves zero orphan worktrees"
  )
}

test_issue3_saved_dag_missing_admission_refusal_and_host_scope_holds() {
  local tmp repo wt dag plan bad_plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  bad_plan="${tmp}/bad-plan.jsonl"
  setup_repo "$repo"
  write_resource_scenario "$dag" "$plan"

  (
    cd -- "$repo"
    # 1. Bare saved dag.json WITHOUT --plan-file -> init succeeds with admission_complete=false,
    #    and claim-next fails closed with actionable refusal and 0 orphan claims/worktrees!
    local init_bare
    init_bare=$("$SYMPHONY_BIN" init --concert bare1 --dag-file "$dag" --worktrees "$wt" --json)
    assert_jq_eq "$init_bare" '.admission_complete' "false" "bare dag.json marks admission incomplete"

    local err_f="${tmp}/missing-adm.err" rc=0
    if "$SYMPHONY_BIN" claim-next --concert bare1 --holder w1 >/dev/null 2>"$err_f"; then rc=0; else rc=$?; fi
    assert_eq "1" "$rc" "claim-next refuses when Taskalisk admission evidence is missing"
    local err_txt
    err_txt=$(cat -- "$err_f")
    assert_contains "$err_txt" "--plan-file" "refusal gives actionable --plan-file hint"
    local n_claims
    n_claims=$(git for-each-ref --format='%(refname)' "refs/symphony/claims/" | wc -l | tr -d ' ')
    assert_eq "0" "$n_claims" "missing admission refusal creates zero orphan claim refs"

    # 2. Mismatched artifact_hash in --plan-file fails closed.
    sed 's/7777777777777777777777777777777777777777777777777777777777777777/9999999999999999999999999999999999999999999999999999999999999999/g' "$plan" >"$bad_plan"
    local rc_bad=0
    if "$SYMPHONY_BIN" refresh-dag --concert bare1 --dag-file "$dag" --plan-file "$bad_plan" >/dev/null 2>&1; then rc_bad=0; else rc_bad=$?; fi
    assert_eq "1" "$rc_bad" "refresh-dag refuses mismatched plan artifact_hash"

    # 3. Supplying matching --plan-file + --sem-capacity restores full saved-DAG admission!
    local ref_ok
    ref_ok=$("$SYMPHONY_BIN" refresh-dag --concert bare1 --dag-file "$dag" --plan-file "$plan" --sem-capacity "gpu=2" --json)
    assert_jq_eq "$ref_ok" '.admission_complete' "true" "refresh-dag with --plan-file marks admission complete"
    local c1
    c1=$("$SYMPHONY_BIN" claim-next --concert bare1 --holder w1 --json)
    assert_jq_eq "$c1" '.issue' "example/res#1" "saved DAG+plan claims #1 and reserves device/gpu"
  )

  # 4. Cross-repo host/ namespace conflicts globally while repo-local holds stay scoped to their repo.
  local repo_host="${tmp}/repo-host" wt_host="${tmp}/wt-host" dag_host="${tmp}/dag-host.json"
  setup_repo "$repo_host"
  printf '%s\n' '{"nodes":[{"id":"x/one#1","holds":["host/gpu","device/local"]},{"id":"x/two#1","holds":["host/gpu/0"]},{"id":"x/two#2","holds":["device/local"]}],"edges":{"declared":[]}}' >"$dag_host"
  (
    cd -- "$repo_host"
    "$SYMPHONY_BIN" init --concert hostprobe --dag-file "$dag_host" --repo "x/two" --allow-unadmitted-dag --worktrees "$wt_host" >/dev/null
    local hblob htree hcommit f_host out_host
    hblob=$(printf '{"issue":"x/one#1","issue_num":1,"concert_id":"other"}\n' | git hash-object -w --stdin)
    htree=$(printf '100644 blob %s\tpayload.json\n' "$hblob" | git mktree)
    hcommit=$(git commit-tree "$htree" -m "claim x/one#1")
    git update-ref "refs/symphony/claims/q/x/one/1" "$hcommit"

    f_host=$("$SYMPHONY_BIN" frontier --concert hostprobe --json)
    out_host=$(jq -c 'map(.id)' <<<"$f_host")
    assert_eq '["x/two#2"]' "$out_host" "host/gpu conflicts across repos while repo-local device/local does not"
  )
}

test_issue3_edge_cases_status_admission_missing_hash_duplicate_meters_and_refresh_union() {
  local tmp repo wt dag plan no_hash_plan repo_dup wt_dup dup_dag repo_union wt_union union_dag
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  no_hash_plan="${tmp}/no-hash-plan.jsonl"
  repo_dup="${tmp}/repo-dup"
  wt_dup="${tmp}/wt-dup"
  dup_dag="${tmp}/dup-dag.json"
  repo_union="${tmp}/repo-union"
  wt_union="${tmp}/wt-union"
  union_dag="${tmp}/union-dag.json"
  setup_repo "$repo"
  setup_repo "$repo_dup"
  setup_repo "$repo_union"
  write_resource_scenario "$dag" "$plan"

  # 1. Duplicate meter names ["gpu", "gpu"] MUST sum to 2 slots and be withheld at capacity 1!
  printf '%s\n' '{"nodes":[{"id":"x/y#1","holds":[],"meters":["gpu","gpu"]}],"edges":{"declared":[]}}' >"$dup_dag"
  (
    cd -- "$repo_dup"
    "$SYMPHONY_BIN" init --concert dup1 --dag-file "$dup_dag" --sem-capacity "gpu=1" --allow-unadmitted-dag --worktrees "$wt_dup" >/dev/null
    local dup_det
    dup_det=$("$SYMPHONY_BIN" status --concert dup1 --json)
    assert_jq_eq "$dup_det" '.frontier | length' "0" "duplicate meter [gpu, gpu] exceeds capacity 1"
    assert_jq_eq "$dup_det" '.withheld[0].reasons[0]' "meter gpu capacity exceeded (used 0 + need 2 > capacity 1)" "duplicate meter slots summed"
  )

  # 2. Active claim retains UNION of snapshot+refreshed holds and MAX per-meter slots after refresh-dag!
  printf '%s\n' '{"nodes":[{"id":"x/y#1","holds":["device/new"],"meters":[{"name":"gpu","slots":2}]},{"id":"x/y#2","holds":["device/old"]},{"id":"x/y#3","holds":["device/new"]},{"id":"x/y#4","meters":[{"name":"gpu","slots":1}]}],"edges":{"declared":[]}}' >"$union_dag"
  (
    cd -- "$repo_union"
    "$SYMPHONY_BIN" init --concert union1 --dag-file "$union_dag" --sem-capacity "gpu=2" --allow-unadmitted-dag --worktrees "$wt_union" >/dev/null
    local ublob utree ucommit union_det
    ublob=$(printf '{"issue":"x/y#1","issue_num":1,"concert_id":"union1","holds":["device/old"],"meters":[{"name":"gpu","slots":1}]}\n' | git hash-object -w --stdin)
    utree=$(printf '100644 blob %s\tpayload.json\n' "$ublob" | git mktree)
    ucommit=$(git commit-tree "$utree" -m "snapshot claim x/y#1")
    git update-ref "refs/symphony/claims/q/x/y/1" "$ucommit"

    union_det=$("$SYMPHONY_BIN" status --concert union1 --json)
    assert_jq_eq "$union_det" '.frontier | length' "0" "both old snapshot hold, newly added hold, and max meter slots enforced"
    assert_jq_eq "$union_det" '.withheld | map(.id) | sort | join(",")' "x/y#2,x/y#3,x/y#4" "all three conflicting tasks withheld"
  )

  (
    cd -- "$repo"
    # 3. status --json preserves admission_complete: false on bare DAG (not coerced to true!).
    "$SYMPHONY_BIN" init --concert st1 --dag-file "$dag" --worktrees "$wt" >/dev/null
    local st_bare
    st_bare=$("$SYMPHONY_BIN" status --concert st1 --json)
    assert_jq_eq "$st_bare" '.admission_complete' "false" "status --json preserves admission_complete=false"

    # 4. Plan file missing artifact_hash MUST fail closed (must not match empty == empty!).
    grep -v '"event":"plan"' "$plan" >"$no_hash_plan"
    printf '{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000001,"seq":1,"run":"01NOHASH000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[]}\n' >>"$no_hash_plan"
    local rc_nh=0
    if "$SYMPHONY_BIN" refresh-dag --concert st1 --dag-file "$dag" --plan-file "$no_hash_plan" >/dev/null 2>&1; then rc_nh=0; else rc_nh=$?; fi
    assert_eq "1" "$rc_nh" "refresh-dag refuses plan missing artifact_hash"

    # 5. status --json merges dag.admission.sem_capacities with state.sem_capacities!
    local plan_cap="${tmp}/plan-cap.jsonl"
    cat "$plan" >"$plan_cap"
    sed -i.bak 's/"semaphores_with_unknown_capacity_treated_as_1":\[\]/"semaphores_with_unknown_capacity_treated_as_1":["net"]/' "$plan_cap"
    "$SYMPHONY_BIN" refresh-dag --concert st1 --dag-file "$dag" --plan-file "$plan_cap" --sem-capacity "gpu=3" >/dev/null
    local st_ok
    st_ok=$("$SYMPHONY_BIN" status --concert st1 --json)
    assert_jq_eq "$st_ok" '.admission_complete' "true" "status --json reports admission_complete=true after refresh"
    assert_jq_eq "$st_ok" '.sem_capacities.gpu' "3" "state sem_capacity reported"
    assert_jq_eq "$st_ok" '.sem_capacities.net' "1" "dag.admission unknown sem_capacity=1 merged into status"

    # 6. Legacy DAG container missing .admission entirely MUST be refused by claim-next (fail closed)!
    local cur_dag_json legacy_dag_json blob tree commit
    cur_dag_json=$(git show refs/symphony/concerts/st1/dag:payload.json)
    legacy_dag_json=$(jq 'del(.admission)' <<<"$cur_dag_json")
    blob=$(printf '%s\n' "$legacy_dag_json" | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    commit=$(git commit-tree "$tree" -m "legacy dag without admission")
    git update-ref "refs/symphony/concerts/st1/dag" "$commit"
    local rc_leg=0
    if "$SYMPHONY_BIN" claim-next --concert st1 --holder w1 >/dev/null 2>&1; then rc_leg=0; else rc_leg=$?; fi
    assert_eq "1" "$rc_leg" "claim-next fails closed on legacy DAG container missing .admission"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_issue3_minimal_probe_exclusive_hold
run_test test_issue3_live_taskalisk_planner_holds_subtree_meter_dispatch_holds_and_release
run_test test_issue3_concurrent_claims_enforce_exclusive_hold_with_no_orphans
run_test test_issue3_saved_dag_missing_admission_refusal_and_host_scope_holds
run_test test_issue3_edge_cases_status_admission_missing_hash_duplicate_meters_and_refresh_union

finish_suite "test_resource_admission.sh"
