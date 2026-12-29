# shellcheck shell=bash
# Concert lifecycle commands: init, status, frontier, refresh-dag, resume, sync, cleanup.

cmd_init() {
  local concert_id="" roadmap="" dag_file="" plan_file="" explicit_repo=""
  local worktrees_dir="" base_branch="" train_slug="" remote="" adopt_train="" boarded_csv=""
  local sem_caps_json="{}" allow_unadmitted=0 json_out=0

  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --roadmap) require_value "$1" "$#"; roadmap=$2; shift 2 ;;
      --dag-file) require_value "$1" "$#"; dag_file=$2; shift 2 ;;
      --plan-file) require_value "$1" "$#"; plan_file=$2; shift 2 ;;
      --repo) require_value "$1" "$#"; explicit_repo=$2; shift 2 ;;
      --sem-capacity)
        require_value "$1" "$#"
        local cap_obj
        cap_obj=$(parse_sem_capacity_arg "$2")
        sem_caps_json=$(jq -c --argjson c "$cap_obj" '. + $c' <<<"$sem_caps_json")
        shift 2
        ;;
      --allow-unadmitted-dag) allow_unadmitted=1; shift ;;
      --worktrees) require_value "$1" "$#"; worktrees_dir=$2; shift 2 ;;
      --base) require_value "$1" "$#"; base_branch=$2; shift 2 ;;
      --train) require_value "$1" "$#"; train_slug=$2; shift 2 ;;
      --remote) require_value "$1" "$#"; remote=$2; shift 2 ;;
      --adopt-train) require_value "$1" "$#"; adopt_train=$2; shift 2 ;;
      --boarded) require_value "$1" "$#"; boarded_csv=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf '%s\n' \
          'usage: git symphony init --concert <id> [--roadmap <ref> | --dag-file <path> [--plan-file <path>]]' \
          '                         [--repo <owner/repo>] [--sem-capacity <name>=<n>]... [--allow-unadmitted-dag]' \
          '                         [--worktrees <dir>] [--base <branch>] [--train <slug>]' \
          '                         [--adopt-train <branch>] [--boarded <csv>] [--remote <name>] [--json]'
        return 0
        ;;
      *) die_usage "init: unknown option: $1" ;;
    esac
  done

  [[ -n $concert_id ]] || die_usage "init: --concert is required"
  validate_concert_id "$concert_id"
  if [[ -n $train_slug ]]; then
    validate_slug "$train_slug"
  fi
  if [[ -n $explicit_repo ]]; then
    validate_repo_slug "$explicit_repo"
  fi
  if [[ -n $dag_file && ! -r $dag_file ]]; then
    die_usage "init: dag file not readable: ${dag_file}"
  fi
  if [[ -n $plan_file && -z $dag_file ]]; then
    die_usage "init: --plan-file requires --dag-file"
  fi
  if [[ -n $plan_file && ! -r $plan_file ]]; then
    die_usage "init: plan file not readable: ${plan_file}"
  fi
  if [[ -n $worktrees_dir ]]; then
    worktrees_dir=$(resolve_abs_dir "$worktrees_dir")
  else
    worktrees_dir=$(default_worktrees_dir)
  fi
  if [[ -z $base_branch ]]; then
    base_branch=$(default_base_branch)
  fi

  symphony_with_lock "init concert ${concert_id}" \
    .git/ \
    "symphony/concerts/${concert_id}/state" \
    "symphony/concerts/${concert_id}/dag" \
    "symphony/concerts/${concert_id}/discoveries" \
    -- init "$concert_id" "$roadmap" "$dag_file" "$plan_file" "$explicit_repo" "$sem_caps_json" "$allow_unadmitted" "$worktrees_dir" "$base_branch" "$train_slug" "$remote" "$adopt_train" "$boarded_csv" "$json_out"
}

_symphony_init_committed=1
_symphony_init_rb_dag_ref=""
_symphony_init_rb_dag_oid=""
_symphony_init_rb_disc_ref=""
_symphony_init_rb_disc_oid=""
_symphony_init_rb_state_ref=""
_symphony_init_rb_state_oid=""
_symphony_init_rb_worktree=""
_symphony_init_rb_branch=""
_symphony_init_rb_concert_dir=""

_symphony_init_rollback() {
  local rc=$?
  if ((_symphony_init_committed == 1)); then
    return "$rc"
  fi

  if [[ -n $_symphony_init_rb_state_ref && -n $_symphony_init_rb_state_oid ]]; then
    git update-ref -d "$_symphony_init_rb_state_ref" "$_symphony_init_rb_state_oid" >/dev/null 2>&1 || true
  fi
  if [[ -n $_symphony_init_rb_disc_ref && -n $_symphony_init_rb_disc_oid ]]; then
    git update-ref -d "$_symphony_init_rb_disc_ref" "$_symphony_init_rb_disc_oid" >/dev/null 2>&1 || true
  fi
  if [[ -n $_symphony_init_rb_dag_ref && -n $_symphony_init_rb_dag_oid ]]; then
    git update-ref -d "$_symphony_init_rb_dag_ref" "$_symphony_init_rb_dag_oid" >/dev/null 2>&1 || true
  fi

  if [[ -n $_symphony_init_rb_worktree ]]; then
    if [[ -d $_symphony_init_rb_worktree ]]; then
      git worktree remove --force "$_symphony_init_rb_worktree" >/dev/null 2>&1 || true
      rmdir -- "$_symphony_init_rb_worktree" >/dev/null 2>&1 || true
    fi
    git worktree prune >/dev/null 2>&1 || true
  fi

  if [[ -n $_symphony_init_rb_branch ]]; then
    if git show-ref --verify --quiet "refs/heads/${_symphony_init_rb_branch}"; then
      git branch -D "$_symphony_init_rb_branch" >/dev/null 2>&1 || true
    fi
  fi

  if [[ -n $_symphony_init_rb_concert_dir && -d $_symphony_init_rb_concert_dir ]]; then
    rmdir -- "$_symphony_init_rb_concert_dir" >/dev/null 2>&1 || true
  fi

  return "$rc"
}

locked_init() {
  local concert_id=$1 roadmap=$2 dag_file=$3 plan_file=$4 explicit_repo=$5
  local sem_caps_json=$6 allow_unadmitted=$7 worktrees_dir=$8 base_branch=$9
  local train_slug=${10} remote=${11} adopt_train=${12} boarded_csv=${13} json_out=${14}

  local state_ref dag_ref disc_ref
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")

  if git show-ref --verify --quiet "$state_ref"; then
    die "concert '${concert_id}' already exists (use 'resume' or 'cleanup' first)" 1
  fi

  local dag_raw="" receipt="" source_kind="taskalisk" exec_repo="" admission_json=""
  if [[ -n $dag_file ]]; then
    dag_raw=$(load_dag_from_file "$dag_file")
    exec_repo=$(resolve_execution_repo_or_die "$dag_raw" "$explicit_repo" "")
    if [[ -n $plan_file ]]; then
      local plan_raw
      plan_raw=$(load_plan_file "$plan_file")
      admission_json=$(extract_plan_admission_json "$plan_raw" "$dag_raw" "$sem_caps_json" "$exec_repo")
      source_kind="dag-file+plan"
    else
      admission_json=$(build_admission_from_dag_only "$dag_raw" "$sem_caps_json" "$allow_unadmitted")
      source_kind="dag-file"
    fi
  else
    local loaded
    loaded=$(load_dag_from_taskalisk "$roadmap" "$sem_caps_json" "$explicit_repo" "")
    dag_raw=$(jq -c '.dag' <<<"$loaded")
    receipt=$(jq -r '.receipt // empty' <<<"$loaded")
    exec_repo=$(jq -r '.execution_repo // empty' <<<"$loaded")
    admission_json=$(jq -c '.admission' <<<"$loaded")
  fi

  local dag_container
  dag_container=$(build_dag_container_json "$concert_id" "$roadmap" "$source_kind" "$receipt" "$dag_raw" "$exec_repo" "$admission_json")

  # Validate --adopt-train branch existence before validating --boarded merge SHAs.
  if [[ -n $adopt_train ]]; then
    if ! git show-ref --verify --quiet "refs/heads/${adopt_train}"; then
      die "init: --adopt-train branch does not exist locally: ${adopt_train}" 1
    fi
  fi

  # Validate --boarded selectors (optionally <issue>=<merge_sha>) before creating branches or worktrees.
  local now merged_json="[]" train_issues_list="[]"
  now=$(symphony_now_iso)
  if [[ -n $boarded_csv ]]; then
    local -a raw_items=()
    IFS=',' read -r -a raw_items <<<"$boarded_csv"
    local tok="" trimmed="" sel_part="" sha_part="" full_boarded_sha="" canonical="" inum=""
    for tok in "${raw_items[@]}"; do
      trimmed=${tok#"${tok%%[![:space:]]*}"}
      trimmed=${trimmed%"${trimmed##*[![:space:]]}"}
      [[ -n $trimmed ]] || continue
      sel_part=$trimmed
      sha_part=""
      full_boarded_sha=""
      if [[ $trimmed == *"="* ]]; then
        sel_part=${trimmed%%=*}
        sha_part=${trimmed#*=}
        [[ -n $sel_part && -n $sha_part ]] || die_usage "init: invalid --boarded entry '${trimmed}' (expected <issue> or <issue>=<merge_sha>)"
        [[ -n $adopt_train ]] || die_usage "init: --boarded <issue>=<merge_sha> requires --adopt-train"
        if ! full_boarded_sha=$(git rev-parse --verify "${sha_part}^{commit}" 2>/dev/null); then
          die "init: --boarded merge SHA '${sha_part}' for '${sel_part}' is not a valid commit" 1
        fi
        if ! git rev-parse --verify "${full_boarded_sha}^2" >/dev/null 2>&1; then
          die "init: --boarded commit '${sha_part}' for '${sel_part}' is not a merge commit" 1
        fi
        if ! git merge-base --is-ancestor "$full_boarded_sha" "refs/heads/${adopt_train}"; then
          die "init: --boarded merge SHA '${sha_part}' for '${sel_part}' is not an ancestor of ${adopt_train}" 1
        fi
        local dup_sha
        dup_sha=$(jq -r --arg sha "$full_boarded_sha" 'any((.merge_sha // "") == $sha)' <<<"$train_issues_list")
        if [[ $dup_sha == "true" ]]; then
          die "init: duplicate --boarded merge SHA '${full_boarded_sha:0:10}' across multiple issues" 1
        fi
      fi
      canonical=$(resolve_issue_selector_or_die "$dag_container" '{}' '[]' "$sel_part")
      inum=$(extract_issue_num "$canonical")
      merged_json=$(jq --arg id "$canonical" 'if index($id) == null then . + [$id] else . end' <<<"$merged_json")
      train_issues_list=$(jq \
        --arg id "$canonical" \
        --argjson num "$inum" \
        --arg msha "$full_boarded_sha" \
        --arg merged_at "$now" \
        'if (map(.issue) | index($id)) == null then . + [{issue: $id, issue_num: $num, branch: null, merge_sha: (if ($msha | length) > 0 then $msha else null end), adopted: true, merged_at: $merged_at}] else . end' \
        <<<"$train_issues_list")
    done
  fi

  local train_branch="" train_wt="" adopted_flag="false" need_wt_create=0
  if [[ -n $adopt_train ]]; then
    adopted_flag="true"
    train_branch=$adopt_train
    if [[ -z $train_slug ]]; then
      train_slug=${adopt_train##*/}
      validate_slug "$train_slug"
    fi
    local existing_wt=""
    existing_wt=$(find_worktree_for_branch "$adopt_train")
    if [[ -n $existing_wt ]]; then
      train_wt=$existing_wt
    else
      train_wt="${worktrees_dir}/${concert_id}/train-${train_slug}"
      need_wt_create=1
    fi
  else
    train_slug=${train_slug:-a}
    train_branch="train/${concert_id}/${train_slug}"
    if git show-ref --verify --quiet "refs/heads/${train_branch}"; then
      die "init: train branch already exists: ${train_branch}" 1
    fi
    train_wt="${worktrees_dir}/${concert_id}/train-${train_slug}"
    need_wt_create=1
  fi

  local discoveries_json
  discoveries_json=$(jq -n --arg cid "$concert_id" '{schema_version: 1, concert_id: $cid, next_seq: 1, tickets: []}')

  local state_json
  state_json=$(jq -n \
    --arg cid "$concert_id" \
    --arg roadmap "$roadmap" \
    --arg exec_repo "$exec_repo" \
    --argjson sem_caps "$sem_caps_json" \
    --arg worktrees_dir "$worktrees_dir" \
    --arg remote "$remote" \
    --arg base_branch "$base_branch" \
    --arg slug "$train_slug" \
    --arg train_branch "$train_branch" \
    --arg train_wt "$train_wt" \
    --argjson adopted "$adopted_flag" \
    --arg now "$now" \
    --argjson merged "$merged_json" \
    --argjson train_list "$train_issues_list" \
    '{
      schema_version: 2,
      concert_id: $cid,
      roadmap: (if ($roadmap | length) > 0 then $roadmap else null end),
      execution_repo: (if ($exec_repo | length) > 0 then $exec_repo else null end),
      sem_capacities: $sem_caps,
      worktrees_dir: $worktrees_dir,
      remote: (if ($remote | length) > 0 then $remote else null end),
      base_branch: $base_branch,
      epoch: 1,
      created_at: $now,
      updated_at: $now,
      active_train: {
        slug: $slug,
        branch: $train_branch,
        worktree: $train_wt,
        base_ref: $base_branch,
        adopted: $adopted,
        created_at: $now
      },
      in_flight_trains: [],
      landed_trains: [],
      merged_tasks: $merged,
      parked_tasks: {},
      ejection_holds: {},
      reconciled_tasks: [],
      train_issues: { ($slug): $train_list },
      ejected_tasks: []
    }')

  _symphony_init_committed=0
  _symphony_init_rb_dag_ref=""
  _symphony_init_rb_dag_oid=""
  _symphony_init_rb_disc_ref=""
  _symphony_init_rb_disc_oid=""
  _symphony_init_rb_state_ref=""
  _symphony_init_rb_state_oid=""
  _symphony_init_rb_worktree=""
  _symphony_init_rb_branch=""
  _symphony_init_rb_concert_dir=""
  trap _symphony_init_rollback EXIT

  local dag_oid disc_oid state_oid
  dag_oid=$(ref_write_json_cas "$dag_ref" "$dag_container" "$SYMPHONY_ZERO_OID" "symphony(${concert_id}): init dag")
  _symphony_init_rb_dag_ref=$dag_ref
  _symphony_init_rb_dag_oid=$dag_oid
  disc_oid=$(ref_write_json_cas "$disc_ref" "$discoveries_json" "$SYMPHONY_ZERO_OID" "symphony(${concert_id}): init discoveries")
  _symphony_init_rb_disc_ref=$disc_ref
  _symphony_init_rb_disc_oid=$disc_oid
  state_oid=$(ref_write_json_cas "$state_ref" "$state_json" "$SYMPHONY_ZERO_OID" "symphony(${concert_id}): init state epoch=1")
  _symphony_init_rb_state_ref=$state_ref
  _symphony_init_rb_state_oid=$state_oid

  if ((need_wt_create)); then
    local concert_wt_dir="${worktrees_dir}/${concert_id}"
    if [[ ! -d $concert_wt_dir ]]; then
      mkdir -p -- "$concert_wt_dir"
      _symphony_init_rb_concert_dir=$concert_wt_dir
    fi
    local wt_path_existed=0
    if [[ -e $train_wt ]]; then
      wt_path_existed=1
    fi
    if [[ $adopted_flag == "true" ]]; then
      if ((wt_path_existed == 0)); then
        _symphony_init_rb_worktree=$train_wt
      fi
      git worktree add --quiet "$train_wt" "$adopt_train"
    else
      _symphony_init_rb_branch=$train_branch
      if ((wt_path_existed == 0)); then
        _symphony_init_rb_worktree=$train_wt
      fi
      git worktree add --quiet -b "$train_branch" "$train_wt" "$base_branch"
    fi
  fi

  _symphony_init_committed=1
  trap - EXIT

  local all_claims other_merged details_json frontier_json withheld_json
  all_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")
  details_json=$(compute_frontier_details_json "$dag_container" "$state_json" "$all_claims" "$other_merged")
  frontier_json=$(jq -c '.eligible' <<<"$details_json")
  withheld_json=$(jq -c '.withheld' <<<"$details_json")

  local result_json
  result_json=$(jq -n \
    --argjson state "$state_json" \
    --argjson dag "$dag_container" \
    --argjson frontier "$frontier_json" \
    --argjson withheld "$withheld_json" \
    --arg dag_oid "$dag_oid" \
    --arg disc_oid "$disc_oid" \
    --arg state_oid "$state_oid" \
    '{
      event: "init",
      concert_id: $state.concert_id,
      execution_repo: $state.execution_repo,
      admission_complete: ($dag.admission.complete // false),
      epoch: $state.epoch,
      active_train: $state.active_train,
      merged_tasks: $state.merged_tasks,
      frontier_count: ($frontier | length),
      frontier: $frontier,
      withheld: $withheld,
      refs: {dag: $dag_oid, discoveries: $disc_oid, state: $state_oid}
    }')

  if ((json_out)); then
    printf '%s\n' "$result_json"
  else
    local fcount bcount
    fcount=$(jq -r '.frontier_count' <<<"$result_json")
    bcount=$(jq -r '.merged_tasks | length' <<<"$result_json")
    printf 'Initialized concert %s (epoch 1, repo %s)\n' "$concert_id" "${exec_repo:-unscoped}"
    printf '  active_train: %s (%s)\n' "$train_branch" "$train_wt"
    printf '  boarded:      %s\n' "$bcount"
    printf '  frontier:     %s ready task(s)\n' "$fcount"
  fi
}

cmd_status() {
  local concert_id="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony status --concert <id> [--json]\n'
        return 0
        ;;
      *) die_usage "status: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "status: --concert is required"
  validate_concert_id "$concert_id"

  local state_ref dag_ref disc_ref
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")

  local state_json dag_container disc_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")
  disc_json=$(ref_read_json_or_die "$disc_ref" "discoveries ref missing for concert '${concert_id}'")

  local remote all_claims other_merged details_json frontier_json withheld_json
  remote=$(jq -r '.remote // empty' <<<"$state_json")
  all_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")
  details_json=$(compute_frontier_details_json "$dag_container" "$state_json" "$all_claims" "$other_merged")
  frontier_json=$(jq -c '.eligible' <<<"$details_json")
  withheld_json=$(jq -c '.withheld' <<<"$details_json")

  local out_json
  out_json=$(jq -n \
    --argjson state "$state_json" \
    --argjson dag "$dag_container" \
    --argjson disc "$disc_json" \
    --argjson claims "$all_claims" \
    --argjson frontier "$frontier_json" \
    --argjson withheld "$withheld_json" \
    '{
      concert_id: $state.concert_id,
      execution_repo: ($state.execution_repo // $dag.execution_repo // $dag.dag.source.repository // null),
      admission_complete: (if ($dag | has("admission")) then ($dag.admission.complete == true) else false end),
      sem_capacities: (($dag.admission.sem_capacities // {}) + ($state.sem_capacities // {})),
      epoch: $state.epoch,
      roadmap: $state.roadmap,
      worktrees_dir: $state.worktrees_dir,
      remote: $state.remote,
      dag_sha256: $dag.dag_sha256,
      active_train: $state.active_train,
      in_flight_trains: $state.in_flight_trains,
      landed_trains: $state.landed_trains,
      merged_tasks: $state.merged_tasks,
      parked_tasks: $state.parked_tasks,
      ejection_holds: ($state.ejection_holds // {}),
      train_issues: $state.train_issues,
      ejected_tasks: $state.ejected_tasks,
      claims: [$claims[] | select(.concert_id == $state.concert_id)],
      all_claims_count: ($claims | length),
      open_discoveries: [$disc.tickets[] | select(.status == "open")],
      frontier: $frontier,
      withheld: $withheld
    }')

  if ((json_out)); then
    printf '%s\n' "$out_json"
  else
    jq -r '
      "Concert: \(.concert_id) (epoch \(.epoch), repo \(.execution_repo // "unscoped"))",
      "  active_train:     \(.active_train.branch) (\(.active_train.worktree))",
      "  in_flight_trains: \(.in_flight_trains | length)",
      "  landed_trains:    \(.landed_trains | length)",
      "  merged_tasks:     \(.merged_tasks | length)",
      "  claimed (self):   \(.claims | length) (repo-wide: \(.all_claims_count))",
      "  parked_tasks:     \(.parked_tasks | length)",
      "  ejection_holds:   \(.ejection_holds | length)",
      "  open_discoveries: \(.open_discoveries | length)",
      "  frontier_ready:   \(.frontier | length) (withheld: \(.withheld | length))"
    ' <<<"$out_json"
  fi
}

cmd_frontier() {
  local concert_id="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony frontier --concert <id> [--json]\n'
        return 0
        ;;
      *) die_usage "frontier: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "frontier: --concert is required"
  validate_concert_id "$concert_id"

  local state_ref dag_ref state_json dag_container
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")

  local remote all_claims other_merged frontier_json
  remote=$(jq -r '.remote // empty' <<<"$state_json")
  all_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")
  frontier_json=$(compute_frontier_json "$dag_container" "$state_json" "$all_claims" "$other_merged")

  if ((json_out)); then
    printf '%s\n' "$frontier_json"
  else
    local count
    count=$(jq 'length' <<<"$frontier_json")
    if ((count == 0)); then
      printf 'No ready tasks on frontier for concert %s\n' "$concert_id"
      return 0
    fi
    jq -r 'to_entries[] | "\(.key + 1). \(.value.id) [wave=\(.value.wave) unlocks=\(.value.unlocks_count)] \(.value.title)"' <<<"$frontier_json"
  fi
}

cmd_refresh_dag() {
  local concert_id="" roadmap="" dag_file="" plan_file="" explicit_repo=""
  local sem_caps_json="{}" has_sem_caps=0 allow_unadmitted=0 json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --roadmap) require_value "$1" "$#"; roadmap=$2; shift 2 ;;
      --dag-file) require_value "$1" "$#"; dag_file=$2; shift 2 ;;
      --plan-file) require_value "$1" "$#"; plan_file=$2; shift 2 ;;
      --repo) require_value "$1" "$#"; explicit_repo=$2; shift 2 ;;
      --sem-capacity)
        require_value "$1" "$#"
        local cap_obj
        cap_obj=$(parse_sem_capacity_arg "$2")
        sem_caps_json=$(jq -c --argjson c "$cap_obj" '. + $c' <<<"$sem_caps_json")
        has_sem_caps=1
        shift 2
        ;;
      --allow-unadmitted-dag) allow_unadmitted=1; shift ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony refresh-dag --concert <id> [--roadmap <ref> | --dag-file <path> [--plan-file <path>]] [--repo <owner/repo>] [--sem-capacity <name>=<n>]... [--allow-unadmitted-dag] [--json]\n'
        return 0
        ;;
      *) die_usage "refresh-dag: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "refresh-dag: --concert is required"
  validate_concert_id "$concert_id"
  if [[ -n $explicit_repo ]]; then
    validate_repo_slug "$explicit_repo"
  fi
  if [[ -n $dag_file && ! -r $dag_file ]]; then
    die_usage "refresh-dag: dag file not readable: ${dag_file}"
  fi
  if [[ -n $plan_file && -z $dag_file ]]; then
    die_usage "refresh-dag: --plan-file requires --dag-file"
  fi
  if [[ -n $plan_file && ! -r $plan_file ]]; then
    die_usage "refresh-dag: plan file not readable: ${plan_file}"
  fi

  symphony_with_lock "refresh-dag concert ${concert_id}" \
    "symphony/concerts/${concert_id}/dag" \
    "symphony/concerts/${concert_id}/state" \
    -- refresh-dag "$concert_id" "$roadmap" "$dag_file" "$plan_file" "$explicit_repo" "$sem_caps_json" "$has_sem_caps" "$allow_unadmitted" "$json_out"
}

locked_refresh_dag() {
  local concert_id=$1 roadmap=$2 dag_file=$3 plan_file=$4 explicit_repo=$5
  local sem_caps_override=$6 has_sem_caps=$7 allow_unadmitted=$8 json_out=$9

  local state_ref dag_ref state_oid dag_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")
  dag_oid=$(ref_oid "$dag_ref")

  local state_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  if [[ -z $roadmap ]]; then
    roadmap=$(jq -r '.roadmap // empty' <<<"$state_json")
  fi

  local existing_exec_repo existing_sem_caps merged_sem_caps
  existing_exec_repo=$(jq -r '.execution_repo // empty' <<<"$state_json")
  existing_sem_caps=$(jq -c '.sem_capacities // {}' <<<"$state_json")
  if ((has_sem_caps)); then
    merged_sem_caps=$(jq -cn --argjson a "$existing_sem_caps" --argjson b "$sem_caps_override" '$a + $b')
  else
    merged_sem_caps=$existing_sem_caps
  fi

  local dag_raw="" receipt="" source_kind="taskalisk" exec_repo="" admission_json=""
  if [[ -n $dag_file ]]; then
    dag_raw=$(load_dag_from_file "$dag_file")
    exec_repo=$(resolve_execution_repo_or_die "$dag_raw" "$explicit_repo" "$existing_exec_repo")
    if [[ -n $plan_file ]]; then
      local plan_raw
      plan_raw=$(load_plan_file "$plan_file")
      admission_json=$(extract_plan_admission_json "$plan_raw" "$dag_raw" "$merged_sem_caps" "$exec_repo")
      source_kind="dag-file+plan"
    else
      admission_json=$(build_admission_from_dag_only "$dag_raw" "$merged_sem_caps" "$allow_unadmitted")
      source_kind="dag-file"
    fi
  else
    local loaded
    loaded=$(load_dag_from_taskalisk "$roadmap" "$merged_sem_caps" "$explicit_repo" "$existing_exec_repo")
    dag_raw=$(jq -c '.dag' <<<"$loaded")
    receipt=$(jq -r '.receipt // empty' <<<"$loaded")
    exec_repo=$(jq -r '.execution_repo // empty' <<<"$loaded")
    admission_json=$(jq -c '.admission' <<<"$loaded")
  fi

  local dag_container now new_state
  dag_container=$(build_dag_container_json "$concert_id" "$roadmap" "$source_kind" "$receipt" "$dag_raw" "$exec_repo" "$admission_json")
  now=$(symphony_now_iso)
  new_state=$(jq \
    --arg now "$now" \
    --arg rm "$roadmap" \
    --arg er "$exec_repo" \
    --argjson caps "$merged_sem_caps" \
    '
    .epoch += 1
    | .updated_at = $now
    | .sem_capacities = $caps
    | if ($rm | length) > 0 then .roadmap = $rm else . end
    | if ($er | length) > 0 then .execution_repo = $er else . end
    ' <<<"$state_json")

  local new_epoch new_dag_sha
  new_epoch=$(jq -r '.epoch' <<<"$new_state")
  new_dag_sha=$(jq -r '.dag_sha256' <<<"$dag_container")

  ref_write_json_cas "$dag_ref" "$dag_container" "$dag_oid" "symphony(${concert_id}): refresh dag epoch=${new_epoch}" >/dev/null
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): bump epoch=${new_epoch} after refresh-dag" >/dev/null

  local remote all_claims other_merged details_json frontier_json withheld_json
  remote=$(jq -r '.remote // empty' <<<"$new_state")
  all_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")
  details_json=$(compute_frontier_details_json "$dag_container" "$new_state" "$all_claims" "$other_merged")
  frontier_json=$(jq -c '.eligible' <<<"$details_json")
  withheld_json=$(jq -c '.withheld' <<<"$details_json")

  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --arg er "$exec_repo" \
      --argjson epoch "$new_epoch" \
      --arg sha "$new_dag_sha" \
      --argjson dag "$dag_container" \
      --argjson frontier "$frontier_json" \
      --argjson withheld "$withheld_json" \
      '{
        event: "refresh-dag",
        concert_id: $cid,
        execution_repo: (if ($er | length) > 0 then $er else null end),
        admission_complete: ($dag.admission.complete // false),
        epoch: $epoch,
        dag_sha256: $sha,
        frontier_count: ($frontier | length),
        frontier: $frontier,
        withheld: $withheld
      }'
  else
    local fcount
    fcount=$(jq 'length' <<<"$frontier_json")
    printf 'Refreshed DAG for concert %s (epoch %s, sha256 %s, frontier %s)\n' \
      "$concert_id" "$new_epoch" "$new_dag_sha" "$fcount"
  fi
}

cmd_resume() {
  local concert_id="" worktrees_override="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --worktrees) require_value "$1" "$#"; worktrees_override=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony resume --concert <id> [--worktrees <dir>] [--json]\n'
        return 0
        ;;
      *) die_usage "resume: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "resume: --concert is required"
  validate_concert_id "$concert_id"
  if [[ -n $worktrees_override ]]; then
    worktrees_override=$(resolve_abs_dir "$worktrees_override")
  fi

  symphony_with_lock "resume concert ${concert_id}" \
    .git/ \
    "symphony/concerts/${concert_id}/state" \
    -- resume "$concert_id" "$worktrees_override" "$json_out"
}

reconcile_one_train() {
  local role=$1 slug=$2 branch=$3 recorded_wt=$4 target_wt=$5
  local status="existing" resolved_wt=$recorded_wt

  local reg="0"
  if [[ -n $recorded_wt && -d $recorded_wt ]]; then
    reg=$(worktree_is_registered "$recorded_wt")
  fi
  if [[ $reg == "1" ]]; then
    status="existing"
    resolved_wt=$recorded_wt
  elif ! git show-ref --verify --quiet "refs/heads/${branch}"; then
    status="missing_branch"
    resolved_wt=$target_wt
  else
    local existing_elsewhere=""
    existing_elsewhere=$(find_worktree_for_branch "$branch")
    if [[ -n $existing_elsewhere ]]; then
      status="existing"
      resolved_wt=$existing_elsewhere
    else
      git worktree prune 2>/dev/null || true
      mkdir -p -- "$(dirname -- "$target_wt")"
      git worktree add --quiet "$target_wt" "$branch"
      status="reattached"
      resolved_wt=$target_wt
    fi
  fi

  jq -n \
    --arg role "$role" \
    --arg slug "$slug" \
    --arg branch "$branch" \
    --arg worktree "$resolved_wt" \
    --arg status "$status" \
    '{role: $role, slug: $slug, branch: $branch, worktree: $worktree, status: $status}'
}

locked_resume() {
  local concert_id=$1 worktrees_override=$2 json_out=$3

  local state_ref dag_ref disc_ref state_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")

  local state_json dag_container disc_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")
  disc_json=$(ref_read_json_or_die "$disc_ref" "discoveries ref missing for concert '${concert_id}'")

  local wt_dir state_changed=0
  wt_dir=$(jq -r '.worktrees_dir' <<<"$state_json")
  if [[ -n $worktrees_override && $worktrees_override != "$wt_dir" ]]; then
    wt_dir=$worktrees_override
    state_json=$(jq --arg dir "$wt_dir" '.worktrees_dir = $dir' <<<"$state_json")
    state_changed=1
  fi

  local reconciled_trains="[]"
  local act_slug act_branch act_wt target_wt rec new_wt
  act_slug=$(jq -r '.active_train.slug' <<<"$state_json")
  act_branch=$(jq -r '.active_train.branch' <<<"$state_json")
  act_wt=$(jq -r '.active_train.worktree' <<<"$state_json")
  target_wt="${wt_dir}/${concert_id}/train-${act_slug}"
  rec=$(reconcile_one_train "active" "$act_slug" "$act_branch" "$act_wt" "$target_wt")
  new_wt=$(jq -r '.worktree' <<<"$rec")
  if [[ $new_wt != "$act_wt" ]]; then
    state_json=$(jq --arg wt "$new_wt" '.active_train.worktree = $wt' <<<"$state_json")
    state_changed=1
  fi
  reconciled_trains=$(jq --argjson r "$rec" '. + [$r]' <<<"$reconciled_trains")

  local inf_count idx
  inf_count=$(jq '.in_flight_trains | length' <<<"$state_json")
  for ((idx = 0; idx < inf_count; idx++)); do
    local is_slug is_branch is_wt itarget irec inew_wt
    is_slug=$(jq -r --argjson i "$idx" '.in_flight_trains[$i].slug' <<<"$state_json")
    is_branch=$(jq -r --argjson i "$idx" '.in_flight_trains[$i].branch' <<<"$state_json")
    is_wt=$(jq -r --argjson i "$idx" '.in_flight_trains[$i].worktree' <<<"$state_json")
    itarget="${wt_dir}/${concert_id}/train-${is_slug}"
    irec=$(reconcile_one_train "in_flight" "$is_slug" "$is_branch" "$is_wt" "$itarget")
    inew_wt=$(jq -r '.worktree' <<<"$irec")
    if [[ $inew_wt != "$is_wt" ]]; then
      state_json=$(jq --argjson i "$idx" --arg wt "$inew_wt" '.in_flight_trains[$i].worktree = $wt' <<<"$state_json")
      state_changed=1
    fi
    reconciled_trains=$(jq --argjson r "$irec" '. + [$r]' <<<"$reconciled_trains")
  done

  if ((state_changed)); then
    local now new_epoch
    now=$(symphony_now_iso)
    state_json=$(jq --arg now "$now" '.epoch += 1 | .updated_at = $now' <<<"$state_json")
    new_epoch=$(jq -r '.epoch' <<<"$state_json")
    ref_write_json_cas "$state_ref" "$state_json" "$state_oid" "symphony(${concert_id}): resume reconcile epoch=${new_epoch}" >/dev/null
  fi

  local remote all_claims other_merged details_json frontier_json withheld_json
  remote=$(jq -r '.remote // empty' <<<"$state_json")
  all_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")
  details_json=$(compute_frontier_details_json "$dag_container" "$state_json" "$all_claims" "$other_merged")
  frontier_json=$(jq -c '.eligible' <<<"$details_json")
  withheld_json=$(jq -c '.withheld' <<<"$details_json")

  local audited_claims="[]"
  local claim_count cidx self_claims
  self_claims=$(jq --arg cid "$concert_id" '[.[] | select(.concert_id == $cid)]' <<<"$all_claims")
  claim_count=$(jq 'length' <<<"$self_claims")
  for ((cidx = 0; cidx < claim_count; cidx++)); do
    local c_obj c_issue c_branch c_wt branch_ok="false" wt_ok="false" orphaned="false" c_hold="null"
    c_obj=$(jq -c --argjson i "$cidx" '.[$i]' <<<"$self_claims")
    c_issue=$(jq -r '.issue' <<<"$c_obj")
    c_branch=$(jq -r '.branch' <<<"$c_obj")
    c_wt=$(jq -r '.worktree' <<<"$c_obj")
    if git show-ref --verify --quiet "refs/heads/${c_branch}"; then
      branch_ok="true"
    fi
    if [[ -n $c_wt && -d $c_wt ]]; then
      local c_reg
      c_reg=$(worktree_is_registered "$c_wt")
      if [[ $c_reg == "1" ]]; then
        wt_ok="true"
      fi
    fi
    if [[ $wt_ok == "false" || $branch_ok == "false" ]]; then
      orphaned="true"
    fi
    local c_norm
    c_norm=$(normalize_issue_key "$c_issue")
    c_hold=$(jq -c --arg norm "$c_norm" '
      def norm_id($id):
        ($id | tostring) as $s
        | if ($s | contains("#")) then ($s | split("#")) as $p | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
          else ($s | ascii_downcase) end;
      ((.ejection_holds // {}) | to_entries | map(select(norm_id(.key) == $norm)) | .[0].value) // null
    ' <<<"$state_json")
    audited_claims=$(jq \
      --argjson c "$c_obj" \
      --argjson b "$branch_ok" \
      --argjson w "$wt_ok" \
      --argjson o "$orphaned" \
      --argjson h "$c_hold" \
      '. + [$c + {branch_exists: $b, worktree_exists: $w, orphaned: $o, ejection_hold: $h}]' \
      <<<"$audited_claims")
  done

  local report_json
  report_json=$(jq -n \
    --argjson state "$state_json" \
    --argjson trains "$reconciled_trains" \
    --argjson claims "$audited_claims" \
    --argjson disc "$disc_json" \
    --argjson frontier "$frontier_json" \
    --argjson withheld "$withheld_json" \
    '{
      event: "resume",
      concert_id: $state.concert_id,
      execution_repo: ($state.execution_repo // null),
      epoch: $state.epoch,
      worktrees_dir: $state.worktrees_dir,
      reconciled_trains: $trains,
      active_claims: $claims,
      orphaned_claims: [$claims[] | select(.orphaned == true)],
      ejection_holds: ($state.ejection_holds // {}),
      open_discoveries: [$disc.tickets[] | select(.status == "open")],
      parked_tasks: $state.parked_tasks,
      frontier: $frontier,
      withheld: $withheld
    }')

  if ((json_out)); then
    printf '%s\n' "$report_json"
  else
    jq -r '
      "Resumed concert \(.concert_id) (epoch \(.epoch))",
      (.reconciled_trains[] | "  train [\(.role)] \(.branch) -> \(.worktree) (\(.status))"),
      "  active_claims:    \(.active_claims | length) (orphaned: \(.orphaned_claims | length))",
      (.orphaned_claims[] | "    ORPHANED \(.issue) branch=\(.branch) (exists=\(.branch_exists)) worktree=\(.worktree) -> run: git symphony reclaim --concert \(.concert_id) --issue \(.issue)"),
      "  ejection_holds:   \(.ejection_holds | length)",
      (.ejection_holds | to_entries[] | "    HELD \(.key) [\(.value.status)]: \(.value.reason)"),
      "  parked_tasks:     \(.parked_tasks | length)",
      "  open_discoveries: \(.open_discoveries | length)",
      "  frontier_ready:   \(.frontier | length) (withheld: \(.withheld | length))"
    ' <<<"$report_json"
  fi
}

cmd_sync() {
  local concert_id="" remote="" direction="both" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --remote) require_value "$1" "$#"; remote=$2; shift 2 ;;
      --direction) require_value "$1" "$#"; direction=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony sync --concert <id> [--remote <name>] [--direction both|push|pull] [--json]\n'
        return 0
        ;;
      *) die_usage "sync: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "sync: --concert is required"
  validate_concert_id "$concert_id"
  case "$direction" in
    both | push | pull) ;;
    *) die_usage "sync: invalid --direction: ${direction} (expected both|push|pull)" ;;
  esac

  symphony_with_lock "sync concert ${concert_id}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    "symphony/concerts/${concert_id}/dag" \
    "symphony/concerts/${concert_id}/discoveries" \
    -- sync "$concert_id" "$remote" "$direction" "$json_out"
}

locked_sync() {
  local concert_id=$1 remote=$2 direction=$3 json_out=$4
  local state_ref dag_ref disc_ref
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")

  if [[ -z $remote ]]; then
    if git show-ref --verify --quiet "$state_ref"; then
      local state_tmp
      state_tmp=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
      remote=$(jq -r '.remote // empty' <<<"$state_tmp")
    fi
  fi
  [[ -n $remote ]] || die_usage "sync: --remote is required (none configured in concert state)"
  if ! git remote get-url "$remote" >/dev/null 2>&1; then
    die "sync: git remote not found: ${remote}" 1
  fi

  local pulled_refs="[]" pushed_refs="[]"

  if [[ $direction == "both" || $direction == "pull" ]]; then
    remote_fetch_claims "$remote"
    local rclaims_list rclaim="" rel_claim="" lclaim="" roid=""
    local remote_prefix="refs/symphony/remote/${remote}/claims/"
    rclaims_list=$(git for-each-ref --format='%(refname)' "$remote_prefix")
    while IFS= read -r rclaim; do
      [[ -n $rclaim ]] || continue
      rel_claim=${rclaim#"$remote_prefix"}
      lclaim="refs/symphony/claims/${rel_claim}"
      roid=$(ref_oid "$rclaim")
      if ! git show-ref --verify --quiet "$lclaim"; then
        git update-ref "$lclaim" "$roid" "$SYMPHONY_ZERO_OID"
        pulled_refs=$(jq --arg r "$lclaim" '. + [$r]' <<<"$pulled_refs")
      fi
    done <<<"$rclaims_list"

    local cref=""
    for cref in "$dag_ref" "$disc_ref" "$state_ref"; do
      local rem_oid
      rem_oid=$(remote_ref_oid "$remote" "$cref")
      if [[ $rem_oid == "$SYMPHONY_ZERO_OID" ]]; then
        continue
      fi
      local tmp_ref="refs/symphony/remote/${remote}/${cref#refs/symphony/}"
      git fetch --quiet "$remote" "+${cref}:${tmp_ref}"
      local loc_oid
      loc_oid=$(ref_oid "$cref")
      if [[ $loc_oid == "$SYMPHONY_ZERO_OID" ]]; then
        git update-ref "$cref" "$rem_oid" "$SYMPHONY_ZERO_OID"
        pulled_refs=$(jq --arg r "$cref" '. + [$r]' <<<"$pulled_refs")
      elif [[ $loc_oid == "$rem_oid" ]]; then
        :
      elif git merge-base --is-ancestor "$loc_oid" "$rem_oid"; then
        git update-ref "$cref" "$rem_oid" "$loc_oid"
        pulled_refs=$(jq --arg r "$cref" '. + [$r]' <<<"$pulled_refs")
      elif git merge-base --is-ancestor "$rem_oid" "$loc_oid"; then
        : # local is ahead; will push in push phase
      else
        die "sync: ref ${cref} diverged between local (${loc_oid}) and ${remote} (${rem_oid})" 1
      fi
    done
  fi

  if [[ $direction == "both" || $direction == "push" ]]; then
    local -a push_args=(push --quiet --atomic)
    local -a refspecs=()
    local cref=""
    for cref in "$dag_ref" "$disc_ref" "$state_ref"; do
      if git show-ref --verify --quiet "$cref"; then
        local rem_oid loc_oid
        rem_oid=$(remote_ref_oid "$remote" "$cref")
        loc_oid=$(ref_oid "$cref")
        if [[ $rem_oid != "$loc_oid" ]]; then
          if [[ $rem_oid == "$SYMPHONY_ZERO_OID" ]]; then
            push_args+=("--force-with-lease=${cref}:")
          else
            push_args+=("--force-with-lease=${cref}:${rem_oid}")
          fi
          refspecs+=("${cref}:${cref}")
          pushed_refs=$(jq --arg r "$cref" '. + [$r]' <<<"$pushed_refs")
        fi
      fi
    done

    local local_claims_list local_claim_ref=""
    local_claims_list=$(git for-each-ref --format='%(refname)' "refs/symphony/claims/")
    while IFS= read -r local_claim_ref; do
      [[ -n $local_claim_ref ]] || continue
      local claim_payload="" c_cid=""
      if claim_payload=$(git show "${local_claim_ref}:payload.json" 2>/dev/null); then
        c_cid=$(jq -r '.concert_id // empty' <<<"$claim_payload")
      fi
      [[ $c_cid == "$concert_id" ]] || continue
      local rem_oid loc_oid
      rem_oid=$(remote_ref_oid "$remote" "$local_claim_ref")
      loc_oid=$(ref_oid "$local_claim_ref")
      if [[ $rem_oid != "$loc_oid" ]]; then
        if [[ $rem_oid == "$SYMPHONY_ZERO_OID" ]]; then
          push_args+=("--force-with-lease=${local_claim_ref}:")
        else
          push_args+=("--force-with-lease=${local_claim_ref}:${rem_oid}")
        fi
        refspecs+=("${local_claim_ref}:${local_claim_ref}")
        pushed_refs=$(jq --arg r "$local_claim_ref" '. + [$r]' <<<"$pushed_refs")
      fi
    done <<<"$local_claims_list"

    if ((${#refspecs[@]} > 0)); then
      if ! git "${push_args[@]}" "$remote" "${refspecs[@]}"; then
        die "sync: atomic CAS push to ${remote} failed (remote moved concurrently)" 1
      fi
    fi
  fi

  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --arg remote "$remote" \
      --arg direction "$direction" \
      --argjson pulled "$pulled_refs" \
      --argjson pushed "$pushed_refs" \
      '{event: "sync", concert_id: $cid, remote: $remote, direction: $direction, pulled: $pulled, pushed: $pushed}'
  else
    local pull_n push_n
    pull_n=$(jq 'length' <<<"$pulled_refs")
    push_n=$(jq 'length' <<<"$pushed_refs")
    printf 'Synced concert %s with %s (pulled %s, pushed %s)\n' \
      "$concert_id" "$remote" "$pull_n" "$push_n"
  fi
}

cmd_cleanup() {
  local concert_id="" force=0 json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --force) force=1; shift ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony cleanup --concert <id> [--force] [--json]\n'
        return 0
        ;;
      *) die_usage "cleanup: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "cleanup: --concert is required"
  validate_concert_id "$concert_id"

  symphony_with_lock "cleanup concert ${concert_id}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    "symphony/concerts/${concert_id}/dag" \
    "symphony/concerts/${concert_id}/discoveries" \
    -- cleanup "$concert_id" "$force" "$json_out"
}

locked_cleanup() {
  local concert_id=$1 force=$2 json_out=$3

  local state_ref dag_ref disc_ref
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")

  local state_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")

  local local_claims active_count
  local_claims=$(list_local_claims_json)
  active_count=$(jq --arg cid "$concert_id" '[.[] | select(.concert_id == $cid)] | length' <<<"$local_claims")
  if ((active_count > 0 && force == 0)); then
    die "cleanup: concert '${concert_id}' still has ${active_count} active claim(s); finish/reclaim them or pass --force" 1
  fi

  local wt_dir managed_root
  wt_dir=$(jq -r '.worktrees_dir' <<<"$state_json")
  managed_root="${wt_dir}/${concert_id}"

  # Remove only worktrees inside managed_root; never touch external adopted worktrees.
  local state_wts wt_path=""
  state_wts=$(jq -r '
    [
      .active_train.worktree,
      (.in_flight_trains[]?.worktree),
      (.landed_trains[]?.worktree),
      (.parked_tasks[]?.worktree)
    ] | map(select(. != null and length > 0)) | unique[]
  ' <<<"$state_json")
  while IFS= read -r wt_path; do
    [[ -n $wt_path ]] || continue
    if [[ $wt_path == "${managed_root}/"* && -d $wt_path ]]; then
      validate_safe_managed_path "$wt_path" "$managed_root"
      if ((force)); then
        git worktree remove --force "$wt_path"
      else
        git worktree remove "$wt_path"
      fi
    fi
  done <<<"$state_wts"

  # Remove any remaining claimed worktrees inside managed_root.
  local claim_wts
  claim_wts=$(jq -r --arg cid "$concert_id" '.[] | select(.concert_id == $cid) | .worktree // empty' <<<"$local_claims")
  while IFS= read -r wt_path; do
    [[ -n $wt_path ]] || continue
    if [[ $wt_path == "${managed_root}/"* && -d $wt_path ]]; then
      validate_safe_managed_path "$wt_path" "$managed_root"
      git worktree remove --force "$wt_path"
    fi
  done <<<"$claim_wts"

  git worktree prune 2>/dev/null || true

  # Delete concert-owned branches only (never delete an external adopted branch).
  local owned_branches br=""
  owned_branches=$(git for-each-ref --format='%(refname:short)' "refs/heads/train/${concert_id}/" "refs/heads/symphony/${concert_id}/")
  while IFS= read -r br; do
    [[ -n $br ]] || continue
    git branch -D "$br" >/dev/null 2>&1 || true
  done <<<"$owned_branches"

  # Delete this concert's claim refs (both qualified and legacy numeric refs).
  local claim_refs cref="" oid=""
  claim_refs=$(jq -r --arg cid "$concert_id" '.[] | select(.concert_id == $cid) | .claim_ref // empty' <<<"$local_claims")
  while IFS= read -r cref; do
    [[ -n $cref ]] || continue
    oid=$(ref_oid "$cref")
    if [[ $oid != "$SYMPHONY_ZERO_OID" ]]; then
      ref_delete_cas "$cref" "$oid"
    fi
  done <<<"$claim_refs"

  local r="" roid=""
  for r in "$state_ref" "$dag_ref" "$disc_ref"; do
    roid=$(ref_oid "$r")
    if [[ $roid != "$SYMPHONY_ZERO_OID" ]]; then
      ref_delete_cas "$r" "$roid"
    fi
  done

  local pending_refs="" pref="" poid=""
  pending_refs=$(git for-each-ref --format='%(refname)' "refs/symphony/concerts/${concert_id}/pending-merges/")
  while IFS= read -r pref; do
    [[ -n $pref ]] || continue
    poid=$(ref_oid "$pref")
    if [[ $poid != "$SYMPHONY_ZERO_OID" ]]; then
      ref_delete_cas "$pref" "$poid"
    fi
  done <<<"$pending_refs"

  if [[ -d $managed_root ]]; then
    validate_safe_managed_path "$managed_root" "$wt_dir"
    rmdir "$managed_root" 2>/dev/null || true
  fi

  if ((json_out)); then
    jq -n --arg cid "$concert_id" '{event: "cleanup", concert_id: $cid, cleaned: true}'
  else
    printf 'Cleaned up concert %s\n' "$concert_id"
  fi
}
