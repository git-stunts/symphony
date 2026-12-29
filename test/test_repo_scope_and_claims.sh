#!/usr/bin/env bash
# Regression & integration tests for Issue #2:
# Prevent claim, branch, and worktree collisions across repositories with the same issue number;
# enforce execution scope at init/refresh; refuse ambiguous bare numeric selectors;
# and preserve upgrade safety for existing legacy numeric claim refs.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

test_issue2_unscoped_graph_probe_and_init_scope_enforcement() {
  # CLI init MUST fail closed on an ambiguous multi-repo DAG without source.repository or --repo,
  # and a qualified claim on x/one#42 must NOT hide x/two#42.
  local raw='{"nodes":[{"id":"x/one#42"},{"id":"x/two#42"}],"edges":{"declared":[]}}'
  local tmp repo wt dag
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/ambig.json"
  setup_repo "$repo"
  printf '%s\n' "$raw" >"$dag"

  (
    cd -- "$repo"
    local err_file="${tmp}/init.err" rc=0
    if "$SYMPHONY_BIN" init --concert amb1 --dag-file "$dag" --allow-unadmitted-dag --worktrees "$wt" >/dev/null 2>"$err_file"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "2" "$rc" "init must refuse multi-repo DAG without execution_repo"
    local err_txt
    err_txt=$(cat -- "$err_file")
    assert_contains "$err_txt" "ambiguous execution scope" "clear execution scope error"

    "$SYMPHONY_BIN" init --concert probe2 --dag-file "$dag" --repo "x/two" --allow-unadmitted-dag --worktrees "$wt" >/dev/null
    local blob tree commit
    blob=$(printf '{"issue":"x/one#42","issue_num":42,"concert_id":"other"}\n' | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    commit=$(git commit-tree "$tree" -m "qualified claim x/one#42")
    git update-ref "refs/symphony/claims/q/x/one/42" "$commit"

    local f_json probe_out
    f_json=$("$SYMPHONY_BIN" frontier --concert probe2 --json)
    probe_out=$(jq -c 'map(.id)' <<<"$f_json")
    assert_eq '["x/two#42"]' "$probe_out" "claim on x/one#42 must not hide x/two#42"
  )
}

test_issue2_foreign_prerequisite_and_refresh_collision_refuses_ambiguous_numeric_selector() {
  local tmp repo wt dag1 plan1 dag2 plan2 dag_wrong_repo
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag1="${tmp}/dag1.json"
  plan1="${tmp}/plan1.jsonl"
  dag2="${tmp}/dag2.json"
  plan2="${tmp}/plan2.jsonl"
  dag_wrong_repo="${tmp}/wrong-repo.json"
  setup_repo "$repo"

  # Foreign prerequisite x/two#42 (open) blocks local x/one#42.
  cat >"$dag1" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "3333333333333333333333333333333333333333333333333333333333333333",
  "source": { "repository": "x/one", "roots": [] },
  "nodes": [
    { "id": "x/two#42", "title": "Foreign prereq", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "x/one#42", "title": "Local consumer", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [{ "from": "x/two#42", "to": "x/one#42" }],
    "reduced": [{ "from": "x/two#42", "to": "x/one#42" }],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["x/two#42"],
  "critical_path": ["x/two#42", "x/one#42"]
}
EOF
  cat >"$plan1" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01SCP100000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"3333333333333333333333333333333333333333333333333333333333333333"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01SCP100000000000000000001","rank":1,"wave":0,"id":"x/two#42","title":"Foreign prereq","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000002,"seq":3,"run":"01SCP100000000000000000001","wave":1,"id":"x/one#42","title":"Local consumer","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000003,"seq":4,"run":"01SCP100000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  # Refresh marks foreign prerequisite x/two#42 done, unlocking local x/one#42 while keeping same-number collision in DAG!
  cat >"$dag2" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "4444444444444444444444444444444444444444444444444444444444444444",
  "source": { "repository": "x/one", "roots": [] },
  "nodes": [
    { "id": "x/two#42", "title": null, "url": null, "state": "done", "status": null, "wave": null, "rank": null, "milestone": null, "opaque": null, "untrusted": null },
    { "id": "x/one#42", "title": "Local consumer", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [{ "from": "x/two#42", "to": "x/one#42" }],
    "reduced": [],
    "redundant": [],
    "completed": [{ "from": "x/two#42", "to": "x/one#42" }]
  },
  "waves": [],
  "frontier": ["x/one#42"],
  "critical_path": ["x/one#42"]
}
EOF
  cat >"$plan2" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01SCP200000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"4444444444444444444444444444444444444444444444444444444444444444"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01SCP200000000000000000001","rank":1,"wave":0,"id":"x/one#42","title":"Local consumer","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000002,"seq":3,"run":"01SCP200000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  jq '.source.repository = "x/two"' "$dag2" >"$dag_wrong_repo"

  (
    cd -- "$repo"
    local init_out
    init_out=$("$SYMPHONY_BIN" init --concert sc1 --dag-file "$dag1" --plan-file "$plan1" --worktrees "$wt" --json)
    assert_jq_eq "$init_out" '.execution_repo' "x/one" "execution_repo recorded"
    assert_jq_eq "$init_out" '.frontier_count' "0" "foreign x/two#42 is NOT claimable and blocks x/one#42"

    # Refresh attempting to change execution_repo MUST fail closed.
    local rc_wrong=0
    if "$SYMPHONY_BIN" refresh-dag --concert sc1 --dag-file "$dag_wrong_repo" --allow-unadmitted-dag >/dev/null 2>&1; then
      rc_wrong=0
    else
      rc_wrong=$?
    fi
    assert_eq "1" "$rc_wrong" "refresh-dag refuses switching execution_repo"

    # Refresh marks foreign prerequisite done -> local x/one#42 unlocks!
    local ref_out
    ref_out=$("$SYMPHONY_BIN" refresh-dag --concert sc1 --dag-file "$dag2" --plan-file "$plan2" --json)
    assert_jq_eq "$ref_out" '.frontier | map(.id) | join(",")' "x/one#42" "x/one#42 unlocked after foreign prereq done"

    local c_out c_wt c_br
    c_out=$("$SYMPHONY_BIN" claim-next --concert sc1 --holder w1 --json)
    assert_jq_eq "$c_out" '.issue' "x/one#42" "claimed x/one#42"
    assert_jq_eq "$c_out" '.claim_ref' "refs/symphony/claims/q/x/one/42" "qualified claim ref"
    c_wt=$(jq -r '.worktree' <<<"$c_out")
    c_br=$(jq -r '.branch' <<<"$c_out")
    commit_file_in_wt "$c_wt" "local42.txt" "ok" "implement x/one#42"

    # Ambiguous bare numeric selector --issue 42 MUST be refused before mutation!
    local amb_err="${tmp}/amb-num.err" rc_amb=0
    if "$SYMPHONY_BIN" merge-to-train --concert sc1 --issue 42 --branch "$c_br" >/dev/null 2>"$amb_err"; then
      rc_amb=0
    else
      rc_amb=$?
    fi
    assert_eq "2" "$rc_amb" "ambiguous numeric --issue 42 refused with exit 2"
    local amb_txt
    amb_txt=$(cat -- "$amb_err")
    assert_contains "$amb_txt" "ambiguous numeric issue selector" "error explains ambiguity"
    assert_ref_exists "refs/symphony/claims/q/x/one/42" "true" "claim untouched after ambiguous refusal"

    # Qualified --issue x/one#42 succeeds cleanly!
    local m_out
    m_out=$("$SYMPHONY_BIN" merge-to-train --concert sc1 --issue "x/one#42" --branch "$c_br" --json)
    assert_jq_eq "$m_out" '.issue' "x/one#42" "qualified merge-to-train succeeded"
    assert_ref_exists "refs/symphony/claims/q/x/one/42" "false" "qualified claim ref released"
  )
}

test_issue2_same_number_across_concerts_and_legacy_numeric_claim_upgrade() {
  local tmp repo wt dag_one plan_one dag_two plan_two
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag_one="${tmp}/one.json"
  plan_one="${tmp}/one.jsonl"
  dag_two="${tmp}/two.json"
  plan_two="${tmp}/two.jsonl"
  setup_repo "$repo"

  cat >"$dag_one" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "5555555555555555555555555555555555555555555555555555555555555555",
  "source": { "repository": "x/one", "roots": [] },
  "nodes": [
    { "id": "x/one#42", "title": "One #42", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["x/one#42"],
  "critical_path": ["x/one#42"]
}
EOF
  cat >"$plan_one" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01ONE100000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"5555555555555555555555555555555555555555555555555555555555555555"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01ONE100000000000000000001","rank":1,"wave":0,"id":"x/one#42","title":"One #42","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000002,"seq":3,"run":"01ONE100000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  cat >"$dag_two" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "6666666666666666666666666666666666666666666666666666666666666666",
  "source": { "repository": "x/two", "roots": [] },
  "nodes": [
    { "id": "x/two#42", "title": "Two #42", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["x/two#42"],
  "critical_path": ["x/two#42"]
}
EOF
  cat >"$plan_two" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01TWO100000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"6666666666666666666666666666666666666666666666666666666666666666"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TWO100000000000000000001","rank":1,"wave":0,"id":"x/two#42","title":"Two #42","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000002,"seq":3,"run":"01TWO100000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert c-one --dag-file "$dag_one" --plan-file "$plan_one" --worktrees "$wt" >/dev/null
    "$SYMPHONY_BIN" init --concert c-two --dag-file "$dag_two" --plan-file "$plan_two" --worktrees "$wt" >/dev/null

    # Seed a legacy numeric claim ref refs/symphony/claims/42 for x/one#42 (simulating in-progress upgrade).
    local legacy_br="symphony/c-one/issue-42"
    local legacy_wt="${wt}/c-one/issue-42"
    mkdir -p -- "${wt}/c-one"
    git worktree add --quiet -b "$legacy_br" "$legacy_wt" train/c-one/a
    commit_file_in_wt "$legacy_wt" "legacy42.txt" "from legacy worker" "legacy #42"
    local legacy_payload legacy_blob legacy_tree legacy_commit
    legacy_payload=$(jq -n --arg br "$legacy_br" --arg wt "$legacy_wt" '{
      schema_version: 1,
      issue: "x/one#42",
      issue_num: 42,
      title: "One #42",
      concert_id: "c-one",
      holder: "legacy-worker",
      branch: $br,
      worktree: $wt,
      claimed_at: "2026-12-28T00:00:00Z",
      base_train: "train/c-one/a"
    }')
    legacy_blob=$(printf '%s\n' "$legacy_payload" | git hash-object -w --stdin)
    legacy_tree=$(printf '100644 blob %s\tpayload.json\n' "$legacy_blob" | git mktree)
    legacy_commit=$(git commit-tree "$legacy_tree" -m "legacy numeric claim 42")
    git update-ref "refs/symphony/claims/42" "$legacy_commit"

    # 1. Competing worker in c-one MUST NOT double-claim x/one#42 while legacy numeric ref exists!
    local rc_dup=0
    if "$SYMPHONY_BIN" claim-next --concert c-one --holder w-new >/dev/null 2>&1; then rc_dup=0; else rc_dup=$?; fi
    assert_eq "1" "$rc_dup" "legacy numeric claim ref prevents double-claiming x/one#42"

    # 2. Meanwhile, c-two CAN claim x/two#42 into its own qualified ref, branch, and worktree!
    local c_two wt_two br_two
    c_two=$("$SYMPHONY_BIN" claim-next --concert c-two --holder w-two --json)
    assert_jq_eq "$c_two" '.issue' "x/two#42" "x/two#42 not hidden by legacy claim on x/one#42"
    assert_jq_eq "$c_two" '.claim_ref' "refs/symphony/claims/q/x/two/42" "distinct qualified claim ref"
    wt_two=$(jq -r '.worktree' <<<"$c_two")
    br_two=$(jq -r '.branch' <<<"$c_two")
    if [[ $wt_two == "$legacy_wt" || $br_two == "$legacy_br" ]]; then
      fail_assert "x/two#42 collided with x/one#42 branch or worktree"
    fi
    assert_ref_exists "refs/symphony/claims/q/x/two/42" "true" "qualified ref created alongside legacy ref"

    # 3. Boarding legacy claim x/one#42 cleanly deletes refs/symphony/claims/42 without touching x/two#42!
    "$SYMPHONY_BIN" merge-to-train --concert c-one --issue "x/one#42" --branch "$legacy_br" >/dev/null
    assert_ref_exists "refs/symphony/claims/42" "false" "legacy numeric claim ref deleted on merge-to-train"
    assert_ref_exists "refs/symphony/claims/q/x/two/42" "true" "x/two#42 claim preserved"

    # 4. Concurrent workers racing for the same qualified task cannot double-claim it.
    "$SYMPHONY_BIN" reclaim --concert c-two --issue "x/two#42" --reason "reset for race" >/dev/null
    local o1="${tmp}/r1.json" o2="${tmp}/r2.json" p1 p2 s1=0 s2=0
    "$SYMPHONY_BIN" claim-next --concert c-two --holder racer-1 --json >"$o1" 2>/dev/null &
    p1=$!
    "$SYMPHONY_BIN" claim-next --concert c-two --holder racer-2 --json >"$o2" 2>/dev/null &
    p2=$!
    if wait "$p1"; then s1=0; else s1=$?; fi
    if wait "$p2"; then s2=0; else s2=$?; fi
    local winners=$(( (s1 == 0 ? 1 : 0) + (s2 == 0 ? 1 : 0) ))
    assert_eq "1" "$winners" "exactly one competing worker claims qualified task x/two#42"
  )
}

test_issue2_ref_encoding_dot_lock_and_numeric_owner_namespace_safety() {
  local tmp repo wt dag_lock plan_lock dag_num plan_num
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag_lock="${tmp}/lock.json"
  plan_lock="${tmp}/lock.jsonl"
  dag_num="${tmp}/num.json"
  plan_num="${tmp}/num.jsonl"
  setup_repo "$repo"

  cat >"$dag_lock" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
  "source": { "repository": "x/y.lock", "roots": [] },
  "nodes": [
    { "id": "x/y.lock#7", "title": "Dot-lock repo task", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["x/y.lock#7"],
  "critical_path": ["x/y.lock#7"]
}
EOF
  cat >"$plan_lock" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01LOCK00000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01LOCK00000000000000000001","rank":1,"wave":0,"id":"x/y.lock#7","title":"Dot-lock repo task","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000002,"seq":3,"run":"01LOCK00000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  cat >"$dag_num" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2",
  "source": { "repository": "42/repo", "roots": [] },
  "nodes": [
    { "id": "42/repo#1", "title": "Numeric owner task", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": { "declared": [], "reduced": [], "redundant": [], "completed": [] },
  "waves": [],
  "frontier": ["42/repo#1"],
  "critical_path": ["42/repo#1"]
}
EOF
  cat >"$plan_num" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01NUM000000000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01NUM000000000000000000001","rank":1,"wave":0,"id":"42/repo#1","title":"Numeric owner task","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000002,"seq":3,"run":"01NUM000000000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF

  (
    cd -- "$repo"
    # 1. Repo name ending in .lock (invalid raw Git ref!) encodes cleanly under refs/symphony/claims/q/...
    "$SYMPHONY_BIN" init --concert lockc --dag-file "$dag_lock" --plan-file "$plan_lock" --worktrees "$wt" >/dev/null
    local cl wtl brl
    cl=$("$SYMPHONY_BIN" claim-next --concert lockc --holder w1 --json)
    assert_jq_eq "$cl" '.claim_ref' "refs/symphony/claims/q/x/y_2elock/7" "dot-lock repo name safely encoded"
    git check-ref-format "refs/symphony/claims/q/x/y_2elock/7"
    wtl=$(jq -r '.worktree' <<<"$cl")
    brl=$(jq -r '.branch' <<<"$cl")
    commit_file_in_wt "$wtl" "lock7.txt" "ok" "implement x/y.lock#7"
    "$SYMPHONY_BIN" merge-to-train --concert lockc --issue "x/y.lock#7" --branch "$brl" >/dev/null
    assert_ref_exists "refs/symphony/claims/q/x/y_2elock/7" "false" "encoded claim ref cleaned up"

    # 2. Legacy refs/symphony/claims/42 coexists with numeric owner repo 42/repo#1 under refs/symphony/claims/q/42/repo/1!
    local blob tree commit
    blob=$(printf '{"issue":"legacy/repo#42","issue_num":42,"concert_id":"legacy"}\n' | git hash-object -w --stdin)
    tree=$(printf '100644 blob %s\tpayload.json\n' "$blob" | git mktree)
    commit=$(git commit-tree "$tree" -m "legacy 42")
    git update-ref "refs/symphony/claims/42" "$commit"

    "$SYMPHONY_BIN" init --concert numc --dag-file "$dag_num" --plan-file "$plan_num" --worktrees "$wt" >/dev/null
    local cn
    cn=$("$SYMPHONY_BIN" claim-next --concert numc --holder w2 --json)
    assert_jq_eq "$cn" '.claim_ref' "refs/symphony/claims/q/42/repo/1" "qualified claim isolated under q/ namespace"
    assert_ref_exists "refs/symphony/claims/42" "true" "legacy ref untouched"
    assert_ref_exists "refs/symphony/claims/q/42/repo/1" "true" "numeric owner qualified ref created alongside legacy 42"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_issue2_unscoped_graph_probe_and_init_scope_enforcement
run_test test_issue2_foreign_prerequisite_and_refresh_collision_refuses_ambiguous_numeric_selector
run_test test_issue2_same_number_across_concerts_and_legacy_numeric_claim_upgrade
run_test test_issue2_ref_encoding_dot_lock_and_numeric_owner_namespace_safety

finish_suite "test_repo_scope_and_claims.sh"
