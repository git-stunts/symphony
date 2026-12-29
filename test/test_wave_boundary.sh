#!/usr/bin/env bash
# Docker-guarded regression tests for Issue #25:
# Anti-chain wave-boundary boarding invariant in `git symphony merge-to-train`.
set -euo pipefail
shopt -s inherit_errexit

TEST_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
TEST_BASE=$(basename -- "${BASH_SOURCE[0]}")
TEST_SCRIPT_PATH="${TEST_DIR}/${TEST_BASE}"
export TEST_SCRIPT_PATH
# shellcheck source=lib/harness.sh
source "${TEST_DIR}/lib/harness.sh"

write_diamond_wave_fixture() {
  local dag_path=$1 plan_path=$2
  cat >"$dag_path" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "4444444444444444444444444444444444444444444444444444444444444444",
  "source": { "repository": "example/wave", "roots": [] },
  "nodes": [
    { "id": "example/wave#1", "title": "Root U", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/wave#2", "title": "Branch V1", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/wave#3", "title": "Branch V2", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": 3, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/wave#4", "title": "Join Z", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": 4, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/wave#5", "title": "Sibling S", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 5, "milestone": null, "opaque": false, "untrusted": false }
  ],
  "edges": {
    "declared": [
      { "from": "example/wave#1", "to": "example/wave#2" },
      { "from": "example/wave#1", "to": "example/wave#3" },
      { "from": "example/wave#2", "to": "example/wave#4" },
      { "from": "example/wave#3", "to": "example/wave#4" }
    ],
    "reduced": [
      { "from": "example/wave#1", "to": "example/wave#2" },
      { "from": "example/wave#1", "to": "example/wave#3" },
      { "from": "example/wave#2", "to": "example/wave#4" },
      { "from": "example/wave#3", "to": "example/wave#4" }
    ],
    "redundant": [],
    "completed": []
  },
  "waves": [],
  "frontier": ["example/wave#1", "example/wave#5"],
  "critical_path": ["example/wave#1", "example/wave#2", "example/wave#4"]
}
EOF
  cat >"$plan_path" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01WAVEPLAN0000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"4444444444444444444444444444444444444444444444444444444444444444"}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01WAVEPLAN0000000000000001","rank":1,"wave":0,"id":"example/wave#1","title":"Root U","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01WAVEPLAN0000000000000001","rank":5,"wave":0,"id":"example/wave#5","title":"Sibling S","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01WAVEPLAN0000000000000001","wave":1,"id":"example/wave#2","title":"Branch V1","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000004,"seq":5,"run":"01WAVEPLAN0000000000000001","wave":1,"id":"example/wave#3","title":"Branch V2","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000005,"seq":6,"run":"01WAVEPLAN0000000000000001","wave":2,"id":"example/wave#4","title":"Join Z","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000006,"seq":7,"run":"01WAVEPLAN0000000000000001","members":["example/wave#1","example/wave#5"],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF
}

test_wave_boundary_refuses_dependent_until_flip_and_allows_siblings() {
  local tmp repo wt dag plan
  tmp=$(make_temp_dir)
  repo="${tmp}/repo"
  wt="${tmp}/wt"
  dag="${tmp}/dag.json"
  plan="${tmp}/plan.jsonl"
  setup_repo "$repo"
  write_diamond_wave_fixture "$dag" "$plan"

  (
    cd -- "$repo"
    "$SYMPHONY_BIN" init --concert wb1 --dag-file "$dag" --plan-file "$plan" --worktrees "$wt" --max-in-flight-trains 2 >/dev/null

    # Board U (#1) on train a.
    local cu wtu bru
    cu=$("$SYMPHONY_BIN" claim-next --concert wb1 --holder w1 --json)
    assert_jq_eq "$cu" '.issue' "example/wave#1" "claim U"
    wtu=$(jq -r '.worktree' <<<"$cu")
    bru=$(jq -r '.branch' <<<"$cu")
    commit_file_in_wt "$wtu" "u.txt" "U" "implement U"
    "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 1 --branch "$bru" >/dev/null

    # Claim V1 (#2), V2 (#3), and sibling S (#5) immediately at rolling-frontier speed.
    local cv1 wtv1 brv1 cv2 wtv2 brv2 cs wts brs
    cv1=$("$SYMPHONY_BIN" claim-next --concert wb1 --holder w2 --json)
    assert_jq_eq "$cv1" '.issue' "example/wave#2" "claim V1 immediately"
    wtv1=$(jq -r '.worktree' <<<"$cv1")
    brv1=$(jq -r '.branch' <<<"$cv1")

    cv2=$("$SYMPHONY_BIN" claim-next --concert wb1 --holder w3 --json)
    assert_jq_eq "$cv2" '.issue' "example/wave#3" "claim V2 immediately"
    wtv2=$(jq -r '.worktree' <<<"$cv2")
    brv2=$(jq -r '.branch' <<<"$cv2")

    cs=$("$SYMPHONY_BIN" claim-next --concert wb1 --holder w4 --json)
    assert_jq_eq "$cs" '.issue' "example/wave#5" "claim sibling S"
    wts=$(jq -r '.worktree' <<<"$cs")
    brs=$(jq -r '.branch' <<<"$cs")

    # Same-wave sibling S boards cleanly onto train a without requiring a flip.
    commit_file_in_wt "$wts" "s.txt" "S" "implement S"
    "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 5 --branch "$brs" >/dev/null

    # Dependent V1 MUST be refused on train a with wave_boundary + train_ready_to_depart: true.
    commit_file_in_wt "$wtv1" "v1.txt" "V1" "implement V1"
    local ref_out="${tmp}/ref.json" ref_err="${tmp}/ref.err" rc=0
    if "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 2 --branch "$brv1" --json >"$ref_out" 2>"$ref_err"; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "wave_boundary refusal must exit 1"
    local ref_json err_txt
    ref_json=$(cat -- "$ref_out")
    err_txt=$(cat -- "$ref_err")
    assert_jq_eq "$ref_json" '.reason' "wave_boundary" "refusal JSON reports wave_boundary"
    assert_jq_eq "$ref_json" '.train_ready_to_depart' "true" "refusal JSON sets train_ready_to_depart: true"
    assert_jq_eq "$ref_json" '.blocking_boarded_issues | join(",")' "example/wave#1" "names blocking prereq U"
    assert_contains "$err_txt" "flip-train" "stderr instructs flip-train"
    assert_ref_exists "refs/symphony/claims/q/example/wave/2" "true" "claim preserved on refusal"
    assert_file_exists "${wtv1}/v1.txt" "true" "worktree preserved on refusal"

    # Flip train a -> b; both V1 and V2 board cleanly onto train b.
    "$SYMPHONY_BIN" flip-train --concert wb1 >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 2 --branch "$brv1" >/dev/null
    commit_file_in_wt "$wtv2" "v2.txt" "V2" "implement V2"
    "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 3 --branch "$brv2" >/dev/null

    # Join Z (#4) refused on train b, then boards on train c after flip.
    local cz wtz brz
    cz=$("$SYMPHONY_BIN" claim-next --concert wb1 --holder w5 --json)
    assert_jq_eq "$cz" '.issue' "example/wave#4" "claim Z"
    wtz=$(jq -r '.worktree' <<<"$cz")
    brz=$(jq -r '.branch' <<<"$cz")
    commit_file_in_wt "$wtz" "z.txt" "Z" "implement Z"
    if "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 4 --branch "$brz" >/dev/null 2>&1; then
      rc=0
    else
      rc=$?
    fi
    assert_eq "1" "$rc" "Z refused on train b"

    "$SYMPHONY_BIN" flip-train --concert wb1 >/dev/null
    "$SYMPHONY_BIN" merge-to-train --concert wb1 --issue 4 --branch "$brz" >/dev/null

    local st
    st=$("$SYMPHONY_BIN" status --concert wb1 --json)
    assert_jq_eq "$st" '.train_issues.a | map(.issue) | join(",")' "example/wave#1,example/wave#5" "train a anti-chain"
    assert_jq_eq "$st" '.train_issues.b | map(.issue) | join(",")' "example/wave#2,example/wave#3" "train b anti-chain"
    assert_jq_eq "$st" '.train_issues.c | map(.issue) | join(",")' "example/wave#4" "train c anti-chain"
  )
}

if [[ ${1-} == "--run" && -n ${2-} ]]; then
  "$2"
  exit 0
fi

run_test test_wave_boundary_refuses_dependent_until_flip_and_allows_siblings

finish_suite "test_wave_boundary.sh"
