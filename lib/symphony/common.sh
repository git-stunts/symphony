# shellcheck shell=bash
# Common helpers, validation, dependency checks, and repo discovery for git-symphony.
# Caller state: defines SYMPHONY_* constants and helper functions; does not modify shell options.

readonly SYMPHONY_VERSION="0.1.0"
readonly SYMPHONY_ZERO_OID="0000000000000000000000000000000000000000"

die() {
  local msg=$1
  local code=${2:-1}
  printf 'git-symphony: %s\n' "$msg" >&2 || :
  exit "$code"
}

die_usage() {
  local msg=$1
  printf 'git-symphony: %s\n' "$msg" >&2 || :
  exit 2
}

warn() {
  local msg=$1
  printf 'git-symphony: warning: %s\n' "$msg" >&2 || :
}

require_value() {
  local opt=$1
  local count=$2
  if ((count < 2)); then
    die_usage "option ${opt} requires a value"
  fi
}

require_core_deps() {
  local missing=0
  if ! command -v git >/dev/null 2>&1; then
    printf 'git-symphony: missing required dependency: git\n' >&2 || :
    missing=1
  fi
  if ! command -v jq >/dev/null 2>&1; then
    printf 'git-symphony: missing required dependency: jq\n' >&2 || :
    missing=1
  fi
  if ! command -v git-locks >/dev/null 2>&1; then
    printf 'git-symphony: missing required dependency: git-locks\n' >&2 || :
    printf '  Install git-locks from https://github.com/git-stunts/locks (make install)\n' >&2 || :
    printf '  and ensure git-locks is on PATH.\n' >&2 || :
    missing=1
  fi
  if ((missing != 0)); then
    exit 2
  fi
}

require_taskalisk() {
  if ! command -v taskalisk >/dev/null 2>&1; then
    printf 'git-symphony: missing required dependency: taskalisk (or pass --dag-file <path>)\n' >&2 || :
    exit 2
  fi
}

validate_concert_id() {
  local cid=$1
  local pattern='^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$'
  if [[ ! $cid =~ $pattern ]]; then
    die_usage "invalid concert id: ${cid} (expected [A-Za-z0-9][A-Za-z0-9._-]{0,63})"
  fi
}

validate_slug() {
  local slug=$1
  local pattern='^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$'
  if [[ ! $slug =~ $pattern ]]; then
    die_usage "invalid train slug: ${slug} (expected [A-Za-z0-9][A-Za-z0-9._-]{0,31})"
  fi
}

validate_discovery_kind() {
  local kind=$1
  case "$kind" in
    failed | missing-edge | new-task | blocked)
      return 0
      ;;
    *)
      die_usage "invalid kind: ${kind} (expected failed|missing-edge|new-task|blocked)"
      ;;
  esac
}

validate_positive_int() {
  local label=$1
  local val=$2
  local pattern='^[1-9][0-9]{0,8}$'
  if [[ ! $val =~ $pattern ]]; then
    die_usage "invalid ${label}: ${val} (expected positive integer)"
  fi
}

normalize_train_slug() {
  local concert_id=$1
  local raw=$2
  local prefix="train/${concert_id}/"
  local slug=$raw
  if [[ $slug == "${prefix}"* ]]; then
    slug=${slug#"${prefix}"}
  fi
  validate_slug "$slug"
  printf '%s\n' "$slug"
}

symphony_now_iso() {
  local now_override=${SYMPHONY_NOW:-}
  if [[ -n $now_override ]]; then
    local epoch_pattern='^[0-9]{1,12}$'
    if [[ $now_override =~ $epoch_pattern ]]; then
      if date -u -r "$now_override" '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null; then
        return 0
      fi
      date -u -d "@${now_override}" '+%Y-%m-%dT%H:%M:%SZ'
      return 0
    fi
    printf '%s\n' "$now_override"
    return 0
  fi
  date -u '+%Y-%m-%dT%H:%M:%SZ'
}

symphony_commit_date() {
  local now_override=${SYMPHONY_NOW:-}
  if [[ -n $now_override ]]; then
    local epoch_pattern='^[0-9]{1,12}$'
    if [[ $now_override =~ $epoch_pattern ]]; then
      printf '%s +0000\n' "$now_override"
      return 0
    fi
    printf '%s\n' "$now_override"
    return 0
  fi
  date -u '+%Y-%m-%dT%H:%M:%SZ'
}

repo_main_root() {
  local common_dir
  if ! common_dir=$(git rev-parse --git-common-dir 2>/dev/null); then
    die "must be run inside a Git repository" 2
  fi
  local abs_common base_common
  abs_common=$(cd -- "$common_dir" && pwd -P)
  base_common=$(basename -- "$abs_common")
  if [[ $base_common == ".git" ]]; then
    dirname -- "$abs_common"
  else
    printf '%s\n' "$abs_common"
  fi
}

default_worktrees_dir() {
  local main_root
  main_root=$(repo_main_root)
  local parent base
  parent=$(dirname -- "$main_root")
  base=$(basename -- "$main_root")
  printf '%s/%s-symphony-worktrees\n' "$parent" "$base"
}

resolve_abs_dir() {
  local raw=$1
  if [[ $raw == /* ]]; then
    printf '%s\n' "${raw%/}"
    return 0
  fi
  local cwd
  cwd=$(pwd -P)
  printf '%s/%s\n' "${cwd%/}" "${raw#./}"
}

validate_safe_managed_path() {
  local target=$1
  local allowed_root=$2
  local main_root
  main_root=$(repo_main_root)
  if [[ -z $target || $target == "/" || $target == "${HOME:-}" || $target == "$main_root" ]]; then
    die "refusing unsafe path operation on: ${target}" 2
  fi
  if [[ -z $allowed_root || $allowed_root == "/" || $allowed_root == "${HOME:-}" || $allowed_root == "$main_root" ]]; then
    die "refusing unsafe managed root: ${allowed_root}" 2
  fi
  local norm_root="${allowed_root%/}"
  if [[ $target != "${norm_root}/"* && $target != "$norm_root" ]]; then
    die "path ${target} is outside managed directory ${norm_root}" 2
  fi
}

extract_issue_num() {
  local raw=$1
  local num=""
  local digits_pattern='^[0-9]+$'
  local ref_pattern='#([0-9]+)$'
  if [[ $raw =~ $digits_pattern ]]; then
    num=$raw
  elif [[ $raw =~ $ref_pattern ]]; then
    num=${BASH_REMATCH[1]}
  else
    die_usage "invalid issue identifier: ${raw} (expected <number> or owner/repo#<number>)"
  fi
  printf '%s\n' "$((10#$num))"
}

resolve_issue_in_dag() {
  local dag_json=$1
  local raw=$2
  local issue_num
  issue_num=$(extract_issue_num "$raw")
  local resolved
  resolved=$(jq -r --arg raw "$raw" --arg num "$issue_num" '
    (.dag.nodes // .nodes // []) as $nodes
    | ($nodes | map(select(.id == $raw)) | .[0].id)
      // ($nodes | map(select((.id | tostring | split("#") | last) == $num)) | .[0].id)
      // (
        ((.dag.source.repository // .source.repository // "") as $repo
         | if ($repo | length) > 0 then "\($repo)#\($num)" else $raw end)
      )
  ' <<<"$dag_json")
  printf '%s\n' "$resolved"
}

find_worktree_for_branch() {
  local branch=$1
  local target_ref="refs/heads/${branch}"
  local wt_list
  wt_list=$(git worktree list --porcelain)
  local current_wt="" line=""
  while IFS= read -r line; do
    if [[ $line == "worktree "* ]]; then
      current_wt=${line#"worktree "}
    elif [[ $line == "branch ${target_ref}" ]]; then
      if [[ -d $current_wt ]]; then
        printf '%s\n' "$current_wt"
        return 0
      fi
    elif [[ -z $line ]]; then
      current_wt=""
    fi
  done <<<"$wt_list"
  printf '\n'
  return 0
}

worktree_is_registered() {
  local wt_path=$1
  local norm_target
  if [[ -d $wt_path ]]; then
    norm_target=$(cd -- "$wt_path" && pwd -P)
  else
    norm_target=${wt_path%/}
  fi
  local wt_list
  wt_list=$(git worktree list --porcelain)
  local line="" current_wt="" norm_wt=""
  while IFS= read -r line; do
    if [[ $line == "worktree "* ]]; then
      current_wt=${line#"worktree "}
      norm_wt=$current_wt
      if [[ -d $current_wt ]]; then
        norm_wt=$(cd -- "$current_wt" && pwd -P)
      fi
      if [[ $norm_wt == "$norm_target" ]]; then
        printf '1\n'
        return 0
      fi
    fi
  done <<<"$wt_list"
  printf '0\n'
  return 0
}

sha256_text() {
  local text=$1
  local line=""
  if command -v shasum >/dev/null 2>&1; then
    line=$(printf '%s\n' "$text" | shasum -a 256)
  elif command -v sha256sum >/dev/null 2>&1; then
    line=$(printf '%s\n' "$text" | sha256sum)
  else
    die "missing sha256 tool (shasum or sha256sum)" 2
  fi
  printf '%s\n' "${line%% *}"
}

default_base_branch() {
  if git show-ref --verify --quiet "refs/heads/main"; then
    printf 'main\n'
    return 0
  fi
  local current
  if current=$(git symbolic-ref --short HEAD 2>/dev/null); then
    printf '%s\n' "$current"
    return 0
  fi
  die "cannot determine base branch; pass --base <branch>" 2
}
