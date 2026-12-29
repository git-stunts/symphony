# shellcheck shell=bash
# Common helpers, validation, dependency checks, qualified issue resolution, and repo discovery.
# Caller state: defines SYMPHONY_* constants and helper functions; does not modify shell options.

readonly SYMPHONY_VERSION="0.2.0"
symphony_object_format=$(git rev-parse --show-object-format 2>/dev/null || printf 'sha1')
if [[ $symphony_object_format == "sha256" ]]; then
  readonly SYMPHONY_ZERO_OID="0000000000000000000000000000000000000000000000000000000000000000"
else
  readonly SYMPHONY_ZERO_OID="0000000000000000000000000000000000000000"
fi
unset symphony_object_format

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

validate_repo_slug() {
  local repo=$1
  local pattern='^[A-Za-z0-9][A-Za-z0-9._-]*/[A-Za-z0-9][A-Za-z0-9._-]*$'
  if [[ ! $repo =~ $pattern ]]; then
    die_usage "invalid repository: ${repo} (expected owner/repo)"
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

parse_sem_capacity_arg() {
  local raw=$1
  local pattern='^([A-Za-z0-9._:/-]+)=([1-9][0-9]{0,8})$'
  if [[ ! $raw =~ $pattern ]]; then
    die_usage "invalid --sem-capacity: ${raw} (expected <name>=<positive-int>)"
  fi
  jq -n --arg name "${BASH_REMATCH[1]}" --argjson cap "$((10#${BASH_REMATCH[2]}))" '{($name): $cap}'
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

# Moves the process to the main worktree root (or the common git dir of a bare repository).
# Commands that remove worktrees call this before symphony_with_lock: the caller's cwd may be
# inside a worktree that gets removed, and both the locked operation and the git-locks wrapper
# (which releases the lock afterwards) need a cwd that still exists.
enter_stable_cwd() {
  local main_root
  main_root=$(repo_main_root)
  cd -- "$main_root" || die "cannot enter repository root: ${main_root}" 1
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
  local digits_pattern='^#?([0-9]+)$'
  local ref_pattern='^[A-Za-z0-9][A-Za-z0-9._-]*/[A-Za-z0-9][A-Za-z0-9._-]*#([0-9]+)$'
  if [[ $raw =~ $digits_pattern ]]; then
    num=${BASH_REMATCH[1]}
  elif [[ $raw =~ $ref_pattern ]]; then
    num=${BASH_REMATCH[1]}
  else
    die_usage "invalid issue identifier: ${raw} (expected <number> or owner/repo#<number>)"
  fi
  printf '%s\n' "$((10#$num))"
}

is_qualified_issue_id() {
  local raw=$1
  local ref_pattern='^[A-Za-z0-9][A-Za-z0-9._-]*/[A-Za-z0-9][A-Za-z0-9._-]*#[0-9]+$'
  if [[ $raw =~ $ref_pattern ]]; then
    printf '1\n'
  else
    printf '0\n'
  fi
}

normalize_issue_key() {
  local raw=$1
  local ref_pattern='^([A-Za-z0-9][A-Za-z0-9._-]*/[A-Za-z0-9][A-Za-z0-9._-]*)#([0-9]+)$'
  if [[ $raw =~ $ref_pattern ]]; then
    local repo_part="${BASH_REMATCH[1],,}"
    local num_part="$((10#${BASH_REMATCH[2]}))"
    printf '%s#%s\n' "$repo_part" "$num_part"
    return 0
  fi
  printf '%s\n' "${raw,,}"
}

# Collision-free, Git-ref-safe encoding for repository owner/name segments.
# Escapes `_` -> `_5f` and `.` -> `_2e` so components never start with `.`,
# contain `..`, or end with `.lock`.
encode_ref_segment() {
  local seg=${1,,}
  seg=${seg//_/"_5f"}
  seg=${seg//./"_2e"}
  printf '%s\n' "$seg"
}

issue_claim_key() {
  local canonical=$1
  local ref_pattern='^([A-Za-z0-9][A-Za-z0-9._-]*)/([A-Za-z0-9][A-Za-z0-9._-]*)#([0-9]+)$'
  if [[ ! $canonical =~ $ref_pattern ]]; then
    die "cannot build qualified claim key from non-qualified issue id: ${canonical}" 2
  fi
  local owner_enc repo_enc num
  owner_enc=$(encode_ref_segment "${BASH_REMATCH[1]}")
  repo_enc=$(encode_ref_segment "${BASH_REMATCH[2]}")
  num="$((10#${BASH_REMATCH[3]}))"
  printf 'q/%s/%s/%s\n' "$owner_enc" "$repo_enc" "$num"
}

issue_branch_name() {
  local concert_id=$1
  local canonical=$2
  local ref_pattern='^([A-Za-z0-9][A-Za-z0-9._-]*)/([A-Za-z0-9][A-Za-z0-9._-]*)#([0-9]+)$'
  if [[ ! $canonical =~ $ref_pattern ]]; then
    die "cannot build branch name from non-qualified issue id: ${canonical}" 2
  fi
  local owner_enc repo_enc num
  owner_enc=$(encode_ref_segment "${BASH_REMATCH[1]}")
  repo_enc=$(encode_ref_segment "${BASH_REMATCH[2]}")
  num="$((10#${BASH_REMATCH[3]}))"
  printf 'symphony/%s/%s/%s/issue-%s\n' "$concert_id" "$owner_enc" "$repo_enc" "$num"
}

issue_worktree_path() {
  local wt_dir=$1
  local concert_id=$2
  local canonical=$3
  local ref_pattern='^([A-Za-z0-9][A-Za-z0-9._-]*)/([A-Za-z0-9][A-Za-z0-9._-]*)#([0-9]+)$'
  if [[ ! $canonical =~ $ref_pattern ]]; then
    die "cannot build worktree path from non-qualified issue id: ${canonical}" 2
  fi
  local owner_enc repo_enc num
  owner_enc=$(encode_ref_segment "${BASH_REMATCH[1]}")
  repo_enc=$(encode_ref_segment "${BASH_REMATCH[2]}")
  num="$((10#${BASH_REMATCH[3]}))"
  printf '%s/%s/%s--%s--issue-%s\n' "$wt_dir" "$concert_id" "$owner_enc" "$repo_enc" "$num"
}

# Resolves --issue <raw> against the concert DAG, state, and active claims.
# Refuses ambiguous bare numeric selectors before any mutation.
resolve_issue_selector_or_die() {
  local dag_container=$1
  local state_json=$2
  local all_claims_json=$3
  local raw=$4
  local issue_num
  issue_num=$(extract_issue_num "$raw")

  local res_json
  res_json=$(jq -n \
    --argjson dag_doc "$dag_container" \
    --argjson state "$state_json" \
    --argjson claims "$all_claims_json" \
    --arg raw "$raw" \
    --arg num "$issue_num" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    def num_of($id):
      ($id | tostring | split("#") | last | tonumber? // -1 | tostring);
    def collect_ids:
      (
        [($dag_doc.dag.nodes // $dag_doc.nodes // [])[]?.id]
        + [($state.merged_tasks // [])[]?]
        + [($state.parked_tasks // {} | keys)[]?]
        + [($state.ejection_holds // {} | keys)[]?]
        + [($claims // [])[]?.issue]
      )
      | map(select(type == "string" and length > 0))
      | reduce .[] as $id ({}; if .[norm_id($id)] == null then .[norm_id($id)] = $id else . end)
      | [.[]];
    collect_ids as $known
    | ($state.execution_repo // $dag_doc.execution_repo // $dag_doc.dag.source.repository // $dag_doc.source.repository // "") as $exec_repo
    | if ($raw | contains("#")) and (($raw | startswith("#")) | not) then
        (norm_id($raw)) as $target_norm
        | ($known | map(select(norm_id(.) == $target_norm)) | .[0]) as $matched
        | if $matched != null then {status: "ok", issue: $matched}
          else {status: "ok", issue: $raw}
          end
      else
        ($known | map(select(num_of(.) == $num)) | sort) as $matches
        | if ($matches | length) > 1 then
            {status: "ambiguous", matches: $matches}
          elif ($matches | length) == 1 then
            {status: "ok", issue: $matches[0]}
          elif ($exec_repo | length) > 0 then
            {status: "ok", issue: "\($exec_repo)#\($num)"}
          else
            {status: "unresolved"}
          end
      end
    ')

  local status
  status=$(jq -r '.status' <<<"$res_json")
  case "$status" in
    ok)
      jq -r '.issue' <<<"$res_json"
      ;;
    ambiguous)
      local matches_csv
      matches_csv=$(jq -r '.matches | join(", ")' <<<"$res_json")
      die_usage "ambiguous numeric issue selector '${raw}' matches multiple qualified issues (${matches_csv}); pass a qualified --issue owner/repo#${issue_num}"
      ;;
    *)
      die_usage "cannot resolve unqualified issue selector '${raw}' without a unique match or execution_repo; pass owner/repo#${issue_num}"
      ;;
  esac
}

resolve_issue_in_dag() {
  local dag_json=$1
  local raw=$2
  resolve_issue_selector_or_die "$dag_json" '{}' '[]' "$raw"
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
