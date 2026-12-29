# shellcheck shell=bash
# Hermetic test harness for git-symphony. Must run inside the isolated Docker container.

SYMPHONY_REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
# shellcheck source=../scripts/require-docker.sh
source "${SYMPHONY_REPO_ROOT}/scripts/require-docker.sh"

SYMPHONY_TARGET_DIR="${CARGO_TARGET_DIR:-${SYMPHONY_REPO_ROOT}/target}"
if [[ $SYMPHONY_TARGET_DIR != /* ]]; then
  if [[ -d $SYMPHONY_TARGET_DIR ]]; then
    SYMPHONY_TARGET_DIR=$(cd -- "$SYMPHONY_TARGET_DIR" && pwd -P)
  else
    SYMPHONY_TARGET_DIR="${PWD%/}/${SYMPHONY_TARGET_DIR#./}"
  fi
fi
SYMPHONY_BIN_DIR="${SYMPHONY_TARGET_DIR}/debug"
if [[ ! -x "${SYMPHONY_BIN_DIR}/git-symphony" && -x "${SYMPHONY_TARGET_DIR}/release/git-symphony" ]]; then
  SYMPHONY_BIN_DIR="${SYMPHONY_TARGET_DIR}/release"
fi
SYMPHONY_BIN="${SYMPHONY_BIN_DIR}/git-symphony"
if [[ ! -x $SYMPHONY_BIN ]]; then
  printf 'harness: missing compiled Rust binary at %s (run cargo build --offline --locked --bin git-symphony)\n' "$SYMPHONY_BIN" >&2
  exit 2
fi
if [[ ! -e "${SYMPHONY_BIN_DIR}/symphony" ]]; then
  ln -sf git-symphony "${SYMPHONY_BIN_DIR}/symphony"
fi
PATH="${SYMPHONY_BIN_DIR}:${PATH}"
export PATH SYMPHONY_BIN
export SYMPHONY_NOW="2026-12-28T00:00:00Z"
export SYMPHONY_LOCK_TTL="30"
export SYMPHONY_LOCK_WAIT="10"
export SYMPHONY_HOLDER="test-runner"

TEST_PASS_COUNT=0
TEST_FAIL_COUNT=0
TEST_TMP_DIRS=()

cleanup_test_tmps() {
  local d=""
  for d in "${TEST_TMP_DIRS[@]+"${TEST_TMP_DIRS[@]}"}"; do
    if [[ -n $d && $d == /tmp/* && -d $d ]]; then
      rm -rf -- "$d"
    fi
  done
}
trap cleanup_test_tmps EXIT

make_temp_dir() {
  local d
  d=$(mktemp -d "${TMPDIR:-/tmp}/symphony-test.XXXXXXXXXX")
  TEST_TMP_DIRS+=("$d")
  printf '%s\n' "$d"
}

setup_repo() {
  local dir=$1
  mkdir -p -- "$dir"
  git init -q -b main "$dir"
  git -C "$dir" config user.name "symphony-test"
  git -C "$dir" config user.email "symphony-test@example.invalid"
  printf 'initial\n' >"${dir}/README.txt"
  git -C "$dir" add README.txt
  git -C "$dir" commit -qm "initial commit"
}

write_dag_fixture() {
  local path=$1
  cat >"$path" <<'EOF'
{
  "_schema": { "id": "taskalisk.dag", "version": "1.0.0" },
  "artifact_hash": "0000000000000000000000000000000000000000000000000000000000000001",
  "source": { "repository": "example/demo", "roots": [] },
  "nodes": [
    { "id": "example/demo#1", "title": "Foundation API", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 1, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#3", "title": "Independent CLI flag", "url": null, "state": "open", "status": "open", "wave": 0, "rank": 2, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#2", "title": "Service layer on API", "url": null, "state": "blocked", "status": "open", "wave": 1, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#4", "title": "Integration on Service + CLI", "url": null, "state": "blocked", "status": "open", "wave": 2, "rank": null, "milestone": null, "opaque": false, "untrusted": false },
    { "id": "example/demo#0", "title": null, "url": null, "state": "done", "status": null, "wave": null, "rank": null, "milestone": null, "opaque": null, "untrusted": null }
  ],
  "edges": {
    "declared": [
      { "from": "example/demo#0", "to": "example/demo#1" },
      { "from": "example/demo#1", "to": "example/demo#2" },
      { "from": "example/demo#2", "to": "example/demo#4" },
      { "from": "example/demo#3", "to": "example/demo#4" }
    ],
    "reduced": [
      { "from": "example/demo#1", "to": "example/demo#2" },
      { "from": "example/demo#2", "to": "example/demo#4" },
      { "from": "example/demo#3", "to": "example/demo#4" }
    ],
    "redundant": [],
    "completed": [
      { "from": "example/demo#0", "to": "example/demo#1" }
    ]
  },
  "waves": [
    { "wave": 0, "label": "Wave 0", "ids": ["example/demo#1", "example/demo#3"] },
    { "wave": 1, "label": "Wave 1", "ids": ["example/demo#2"] },
    { "wave": 2, "label": "Wave 2", "ids": ["example/demo#4"] }
  ],
  "frontier": ["example/demo#1", "example/demo#3"],
  "critical_path": ["example/demo#1", "example/demo#2", "example/demo#4"]
}
EOF
}

write_plan_fixture() {
  local path=$1
  cat >"$path" <<'EOF'
{"_schema":{"id":"taskalisk.plan","version":"1.5.0"},"event":"plan","t":1798470000000,"seq":1,"run":"01TESTPLAN0000000000000001","mode":"github","outcome":"compiled","ok":true,"error_codes":[],"artifact_hash":"0000000000000000000000000000000000000000000000000000000000000001","frontier":["example/demo#1","example/demo#3"],"batch":["example/demo#1","example/demo#3"]}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000001,"seq":2,"run":"01TESTPLAN0000000000000001","rank":1,"wave":0,"id":"example/demo#1","title":"Foundation API","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.frontier_node","version":"1.1.0"},"event":"frontier_node","t":1798470000002,"seq":3,"run":"01TESTPLAN0000000000000001","rank":2,"wave":0,"id":"example/demo#3","title":"Independent CLI flag","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000003,"seq":4,"run":"01TESTPLAN0000000000000001","wave":1,"id":"example/demo#2","title":"Service layer on API","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.node","version":"1.1.0"},"event":"node","t":1798470000004,"seq":5,"run":"01TESTPLAN0000000000000001","wave":2,"id":"example/demo#4","title":"Integration on Service + CLI","status":"open","holds":[],"meters":[],"opaque":false,"untrusted":false}
{"_schema":{"id":"taskalisk.batch","version":"1.1.0"},"event":"batch","t":1798470000005,"seq":6,"run":"01TESTPLAN0000000000000001","members":[],"skipped":[],"semaphores_with_unknown_capacity_treated_as_1":[]}
EOF
}

commit_file_in_wt() {
  local wt=$1 rel_path=$2 content=$3 msg=$4
  printf '%s\n' "$content" >"${wt}/${rel_path}"
  git -C "$wt" add -- "$rel_path"
  git -C "$wt" commit -qm "$msg"
}

fail_assert() {
  printf '  ASSERTION FAILED: %s\n' "$1" >&2
  exit 1
}

assert_eq() {
  local expected=$1 actual=$2 label=$3
  if [[ $actual != "$expected" ]]; then
    fail_assert "${label}: expected '${expected}', got '${actual}'"
  fi
}

assert_jq_eq() {
  local json=$1 expr=$2 expected=$3 label=$4
  local actual
  actual=$(jq -r "$expr" <<<"$json")
  assert_eq "$expected" "$actual" "$label"
}

assert_ref_exists() {
  local ref=$1 expected=$2 label=$3
  local actual="false"
  if git show-ref --verify --quiet "$ref"; then
    actual="true"
  fi
  assert_eq "$expected" "$actual" "$label"
}

assert_file_exists() {
  local path=$1 expected=$2 label=$3
  local actual="false"
  if [[ -f $path ]]; then
    actual="true"
  fi
  assert_eq "$expected" "$actual" "$label"
}

assert_path_exists() {
  local path=$1 expected=$2 label=$3
  local actual="false"
  if [[ -e $path ]]; then
    actual="true"
  fi
  assert_eq "$expected" "$actual" "$label"
}

assert_contains() {
  local haystack=$1 needle=$2 label=$3
  if [[ $haystack != *"$needle"* ]]; then
    fail_assert "${label}: expected output to contain '${needle}', got: ${haystack}"
  fi
}

run_test() {
  local name=$1
  local script_path=${TEST_SCRIPT_PATH:?TEST_SCRIPT_PATH required}
  printf 'RUN  %s\n' "$name"
  local rc=0
  if bash "$script_path" --run "$name"; then
    rc=0
  else
    rc=$?
  fi
  if ((rc == 0)); then
    TEST_PASS_COUNT=$((TEST_PASS_COUNT + 1))
    printf 'PASS %s\n' "$name"
  else
    TEST_FAIL_COUNT=$((TEST_FAIL_COUNT + 1))
    printf 'FAIL %s (exit %d)\n' "$name" "$rc" >&2
  fi
}

finish_suite() {
  local suite_name=$1
  printf '%s: %d passed, %d failed\n' "$suite_name" "$TEST_PASS_COUNT" "$TEST_FAIL_COUNT"
  if ((TEST_FAIL_COUNT > 0 || TEST_PASS_COUNT == 0)); then
    return 1
  fi
  return 0
}
