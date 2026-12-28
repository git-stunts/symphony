# shellcheck shell=bash
# Custom Git ref containers (refs/symphony/...) and git-locks admission helpers.
# Every container ref points to a Git commit containing payload.json so history,
# atomic CAS (git update-ref), and standard git push/fetch work everywhere.

concert_state_ref() {
  printf 'refs/symphony/concerts/%s/state\n' "$1"
}

concert_dag_ref() {
  printf 'refs/symphony/concerts/%s/dag\n' "$1"
}

concert_discoveries_ref() {
  printf 'refs/symphony/concerts/%s/discoveries\n' "$1"
}

concert_pending_merge_ref() {
  local concert_id=$1
  local key=$2
  local is_qual
  is_qual=$(is_qualified_issue_id "$key")
  if [[ $is_qual == "1" ]]; then
    local ckey
    ckey=$(issue_claim_key "$key")
    printf 'refs/symphony/concerts/%s/pending-merges/%s\n' "$concert_id" "$ckey"
    return 0
  fi
  printf 'refs/symphony/concerts/%s/pending-merges/%s\n' "$concert_id" "$key"
}

claim_ref() {
  local key=$1
  local is_qual
  is_qual=$(is_qualified_issue_id "$key")
  if [[ $is_qual == "1" ]]; then
    local ckey
    ckey=$(issue_claim_key "$key")
    printf 'refs/symphony/claims/%s\n' "$ckey"
    return 0
  fi
  printf 'refs/symphony/claims/%s\n' "$key"
}

admission_ref() {
  printf 'refs/symphony/admission\n'
}

remote_admission_mirror_ref() {
  printf 'refs/symphony/remote/%s/admission\n' "$1"
}

remote_claim_mirror_ref() {
  local remote=$1
  local cref=$2
  local rel=${cref#"refs/symphony/claims/"}
  printf 'refs/symphony/remote/%s/claims/%s\n' "$remote" "$rel"
}

prune_remote_claim_mirror() {
  local remote=$1
  local cref=$2
  local mirror
  mirror=$(remote_claim_mirror_ref "$remote" "$cref")
  if git show-ref --verify --quiet "$mirror"; then
    git update-ref -d "$mirror" >/dev/null 2>&1 || true
  fi
}

legacy_claim_ref() {
  printf 'refs/symphony/claims/%s\n' "$1"
}

# Locates the active local claim ref for a canonical qualified issue ID,
# checking the qualified ref first and falling back to a legacy numeric claim ref
# only when that legacy claim belongs to the same qualified issue (or is unqualified).
find_claim_ref_for_issue() {
  local canonical=$1
  local qref
  qref=$(claim_ref "$canonical")
  if git show-ref --verify --quiet "$qref"; then
    printf '%s\n' "$qref"
    return 0
  fi

  local inum lref
  inum=$(extract_issue_num "$canonical")
  lref=$(legacy_claim_ref "$inum")
  if git show-ref --verify --quiet "$lref"; then
    local payload="" c_issue="" target_norm="" c_norm=""
    if payload=$(git show "${lref}:payload.json" 2>/dev/null); then
      c_issue=$(jq -r '.issue // empty' <<<"$payload")
      local is_qual="0"
      if [[ -n $c_issue ]]; then
        is_qual=$(is_qualified_issue_id "$c_issue")
      fi
      if [[ -z $c_issue || $is_qual != "1" ]]; then
        printf '%s\n' "$lref"
        return 0
      fi
      target_norm=$(normalize_issue_key "$canonical")
      c_norm=$(normalize_issue_key "$c_issue")
      if [[ $c_norm == "$target_norm" ]]; then
        printf '%s\n' "$lref"
        return 0
      fi
    fi
  fi
  printf '\n'
  return 0
}

ref_oid() {
  local ref=$1
  local oid
  if oid=$(git rev-parse --verify --quiet "$ref" 2>/dev/null); then
    printf '%s\n' "$oid"
    return 0
  fi
  printf '%s\n' "$SYMPHONY_ZERO_OID"
  return 0
}

ref_read_json_or_die() {
  local ref=$1
  local err_msg=$2
  if ! git show-ref --verify --quiet "$ref"; then
    die "$err_msg" 1
  fi
  git show "${ref}:payload.json"
}

build_json_commit() {
  local json_payload=$1
  local expected_old_oid=$2
  local commit_msg=$3

  local blob_oid tree_oid commit_date
  blob_oid=$(printf '%s\n' "$json_payload" | git hash-object -w --stdin)
  tree_oid=$(printf '100644 blob %s\tpayload.json\n' "$blob_oid" | git mktree)
  commit_date=$(symphony_commit_date)

  local -a commit_args=(commit-tree "$tree_oid" -m "$commit_msg")
  if [[ $expected_old_oid != "$SYMPHONY_ZERO_OID" ]]; then
    commit_args+=(-p "$expected_old_oid")
  fi

  GIT_AUTHOR_NAME="git-symphony" \
  GIT_AUTHOR_EMAIL="symphony@git-stunts.local" \
  GIT_AUTHOR_DATE="$commit_date" \
  GIT_COMMITTER_NAME="git-symphony" \
  GIT_COMMITTER_EMAIL="symphony@git-stunts.local" \
  GIT_COMMITTER_DATE="$commit_date" \
  git "${commit_args[@]}"
}

ref_write_json_cas() {
  local ref=$1
  local json_payload=$2
  local expected_old_oid=$3
  local commit_msg=$4

  local commit_oid
  commit_oid=$(build_json_commit "$json_payload" "$expected_old_oid" "$commit_msg")
  if ! git update-ref "$ref" "$commit_oid" "$expected_old_oid"; then
    die "atomic CAS update failed for ${ref} (expected ${expected_old_oid})" 1
  fi
  printf '%s\n' "$commit_oid"
}

ref_try_create_json_cas() {
  local ref=$1
  local json_payload=$2
  local commit_msg=$3

  local commit_oid
  commit_oid=$(build_json_commit "$json_payload" "$SYMPHONY_ZERO_OID" "$commit_msg")
  if git update-ref "$ref" "$commit_oid" "$SYMPHONY_ZERO_OID" 2>/dev/null; then
    printf '%s\n' "$commit_oid"
    return 0
  fi
  printf '\n'
  return 0
}

ref_delete_cas() {
  local ref=$1
  local expected_old_oid=$2
  git update-ref -d "$ref" "$expected_old_oid"
}

list_all_claims_json() {
  local remote_filter=${1:-}
  local -a ref_patterns=("refs/symphony/claims/")
  if [[ -n $remote_filter ]]; then
    ref_patterns+=("refs/symphony/remote/${remote_filter}/claims/")
  fi

  local refs_out
  refs_out=$(git for-each-ref --format='%(refname)' "${ref_patterns[@]}")
  local items="" ref="" payload="" enriched=""
  while IFS= read -r ref; do
    [[ -n $ref ]] || continue
    if payload=$(git show "${ref}:payload.json" 2>/dev/null); then
      enriched=$(jq -c --arg r "$ref" '. + {claim_ref: $r}' <<<"$payload")
      items+="${enriched}"$'\n'
    fi
  done <<<"$refs_out"

  if [[ -z $items ]]; then
    printf '[]\n'
    return 0
  fi
  jq -s '
    def norm_key:
      if ((.issue // "") | length) > 0 then
        (.issue | tostring) as $s
        | if ($s | contains("#")) then
            ($s | split("#")) as $p
            | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
          else
            ($s | ascii_downcase)
          end
      else
        (.claim_ref // (.issue_num | tostring))
      end;
    unique_by(norm_key)
  ' <<<"$items"
}

list_local_claims_json() {
  local refs_out
  refs_out=$(git for-each-ref --format='%(refname)' "refs/symphony/claims/")
  local items="" ref="" payload="" enriched=""
  while IFS= read -r ref; do
    [[ -n $ref ]] || continue
    if payload=$(git show "${ref}:payload.json" 2>/dev/null); then
      enriched=$(jq -c --arg r "$ref" '. + {claim_ref: $r}' <<<"$payload")
      items+="${enriched}"$'\n'
    fi
  done <<<"$refs_out"

  if [[ -z $items ]]; then
    printf '[]\n'
    return 0
  fi
  jq -s '.' <<<"$items"
}

list_other_concerts_merged_json() {
  local self_concert=$1
  local self_ref
  self_ref=$(concert_state_ref "$self_concert")
  local refs_out
  refs_out=$(git for-each-ref --format='%(refname)' "refs/symphony/concerts/")
  local items="" ref="" payload=""
  while IFS= read -r ref; do
    [[ -n $ref ]] || continue
    [[ $ref == "$self_ref" ]] && continue
    [[ $ref == */state ]] || continue
    if payload=$(git show "${ref}:payload.json" 2>/dev/null); then
      items+="${payload}"$'\n'
    fi
  done <<<"$refs_out"

  if [[ -z $items ]]; then
    printf '[]\n'
    return 0
  fi
  jq -s '[.[].merged_tasks[]?] | unique' <<<"$items"
}

remote_ref_oid() {
  local remote=$1
  local ref=$2
  local ls_out="" line=""
  ls_out=$(git ls-remote "$remote" "$ref" 2>/dev/null || true)
  line=${ls_out%%$'\n'*}
  if [[ -n $line ]]; then
    printf '%s\n' "${line%%$'\t'*}"
    return 0
  fi
  printf '%s\n' "$SYMPHONY_ZERO_OID"
}

remote_fetch_claims() {
  local remote=$1
  local has_claims=""
  has_claims=$(git ls-remote "$remote" "refs/symphony/claims/*" 2>/dev/null || true)
  if [[ -z $has_claims ]]; then
    local stale_refs stale=""
    stale_refs=$(git for-each-ref --format='%(refname)' "refs/symphony/remote/${remote}/claims/")
    while IFS= read -r stale; do
      [[ -n $stale ]] || continue
      git update-ref -d "$stale" || true
    done <<<"$stale_refs"
    return 0
  fi
  git fetch --quiet --prune "$remote" "+refs/symphony/claims/*:refs/symphony/remote/${remote}/claims/*"
}

remote_try_push_claim_cas() {
  local remote=$1
  local ref=$2
  if git push --quiet --force-with-lease="${ref}:" "$remote" "${ref}:${ref}" 2>/dev/null; then
    printf 'ok\n'
  else
    printf 'conflict\n'
  fi
}

remote_fetch_admission() {
  local remote=$1
  local aref mirror rem_oid
  aref=$(admission_ref)
  mirror=$(remote_admission_mirror_ref "$remote")
  rem_oid=$(remote_ref_oid "$remote" "$aref")
  if [[ $rem_oid == "$SYMPHONY_ZERO_OID" ]]; then
    if git show-ref --verify --quiet "$mirror"; then
      git update-ref -d "$mirror" >/dev/null 2>&1 || true
    fi
    printf '%s\n' "$SYMPHONY_ZERO_OID"
    return 0
  fi
  git fetch --quiet "$remote" "+${aref}:${mirror}"
  ref_oid "$mirror"
}

# Atomically publishes a claim ref AND advances the shared remote admission ledger
# (`refs/symphony/admission`) with compare-and-swap so concurrent clones racing on
# different issues that share an exclusive hold or capacity-limited meter cannot both succeed.
remote_try_push_claim_with_admission_cas() {
  local remote=$1
  local cref=$2
  local claim_payload=$3
  local expected_adm_oid=$4
  local commit_msg=$5

  local aref mirror base_adm_json new_adm_json new_adm_oid
  aref=$(admission_ref)
  mirror=$(remote_admission_mirror_ref "$remote")
  if [[ $expected_adm_oid != "$SYMPHONY_ZERO_OID" ]] && git show-ref --verify --quiet "$mirror"; then
    base_adm_json=$(git show "${mirror}:payload.json" 2>/dev/null || printf '{"schema_version":1,"generation":0,"claims":{}}\n')
  else
    base_adm_json='{"schema_version":1,"generation":0,"claims":{}}'
  fi

  local claim_issue norm_key
  claim_issue=$(jq -r '.issue' <<<"$claim_payload")
  norm_key=$(normalize_issue_key "$claim_issue")
  new_adm_json=$(jq \
    --arg k "$norm_key" \
    --argjson c "$claim_payload" \
    '.schema_version = 1 | .generation = ((.generation // 0) + 1) | .claims = ((.claims // {}) | .[$k] = $c)' \
    <<<"$base_adm_json")
  new_adm_oid=$(build_json_commit "$new_adm_json" "$expected_adm_oid" "$commit_msg")

  local adm_lease="${aref}:"
  if [[ $expected_adm_oid != "$SYMPHONY_ZERO_OID" ]]; then
    adm_lease="${aref}:${expected_adm_oid}"
  fi

  if git push --quiet --atomic \
    --force-with-lease="${cref}:" \
    --force-with-lease="$adm_lease" \
    "$remote" \
    "${cref}:${cref}" \
    "${new_adm_oid}:${aref}" 2>/dev/null; then
    git update-ref "$mirror" "$new_adm_oid" >/dev/null 2>&1 || true
    printf 'ok\n'
  else
    printf 'conflict\n'
  fi
}

# Atomically deletes a remote claim ref and removes its reservation from the shared
# remote admission ledger (retrying CAS on the admission ledger if another clone updated it).
remote_try_delete_claim_cas() {
  local remote=$1
  local ref=$2
  local expected_oid=$3
  local canonical_issue=${4:-}

  local cur_remote
  cur_remote=$(remote_ref_oid "$remote" "$ref")
  if [[ $cur_remote != "$SYMPHONY_ZERO_OID" ]]; then
    if ! git push --quiet --force-with-lease="${ref}:${expected_oid}" "$remote" ":${ref}" 2>/dev/null; then
      warn "could not delete remote claim ${ref} on ${remote}"
    fi
  fi
  prune_remote_claim_mirror "$remote" "$ref"

  if [[ -n $canonical_issue ]]; then
    local norm_key aref mirror attempt=0
    norm_key=$(normalize_issue_key "$canonical_issue")
    aref=$(admission_ref)
    mirror=$(remote_admission_mirror_ref "$remote")
    for ((attempt = 0; attempt < 5; attempt++)); do
      local rem_adm_oid
      rem_adm_oid=$(remote_fetch_admission "$remote")
      if [[ $rem_adm_oid == "$SYMPHONY_ZERO_OID" ]]; then
        break
      fi
      local base_adm_json has_key
      base_adm_json=$(git show "${mirror}:payload.json" 2>/dev/null || printf '{}')
      has_key=$(jq -r --arg k "$norm_key" '((.claims // {}) | has($k))' <<<"$base_adm_json")
      if [[ $has_key != "true" ]]; then
        break
      fi
      local new_adm_json new_adm_oid
      new_adm_json=$(jq --arg k "$norm_key" '
        .generation = ((.generation // 0) + 1)
        | .claims = ((.claims // {}) | del(.[$k]))
      ' <<<"$base_adm_json")
      new_adm_oid=$(build_json_commit "$new_adm_json" "$rem_adm_oid" "symphony: release remote admission ${canonical_issue}")
      if git push --quiet --force-with-lease="${aref}:${rem_adm_oid}" "$remote" "${new_adm_oid}:${aref}" 2>/dev/null; then
        git update-ref "$mirror" "$new_adm_oid" >/dev/null 2>&1 || true
        break
      fi
    done
  fi
}

symphony_with_lock() {
  local note=$1
  shift
  local -a lock_keys=()
  while (($#)); do
    if [[ $1 == "--" ]]; then
      shift
      break
    fi
    lock_keys+=("$1")
    shift
  done

  if ((${#lock_keys[@]} == 0)); then
    die "internal error: symphony_with_lock called without lock keys" 2
  fi

  local ttl="${SYMPHONY_LOCK_TTL:-60}"
  local wait_s="${SYMPHONY_LOCK_WAIT:-30}"
  local holder="${SYMPHONY_HOLDER:-${USER:-worker}}"
  local job_id="symphony-$$-${RANDOM}"
  validate_positive_int "SYMPHONY_LOCK_TTL" "$ttl"

  local -a lock_cmd=(
    git-locks with
    --job "$job_id"
    --holder "$holder"
    --ttl "$ttl"
    --wait "$wait_s"
    --note "$note"
    "${lock_keys[@]}"
    --
    "$SYMPHONY_BIN" __locked "$@"
  )

  local status=0
  if GIT_LOCKS_STORE=self "${lock_cmd[@]}"; then
    status=0
  else
    status=$?
  fi
  return "$status"
}
