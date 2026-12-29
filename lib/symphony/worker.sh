# shellcheck shell=bash
# Worker commands: claim-next, merge-to-train, park, unpark, reclaim.

cmd_claim_next() {
  local concert_id="" issue_raw="" holder="" remote="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue)
        # Validated here so an empty value is a usage error, never a fallback to the top-ranked task.
        require_value "$1" "$#"
        issue_raw=$2
        extract_issue_num "$issue_raw" >/dev/null
        shift 2
        ;;
      --holder) require_value "$1" "$#"; holder=$2; shift 2 ;;
      --remote) require_value "$1" "$#"; remote=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony claim-next --concert <id> [--issue <owner/repo#N|N>] [--holder <id>] [--remote <name>] [--json]\n'
        return 0
        ;;
      *) die_usage "claim-next: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "claim-next: --concert is required"
  validate_concert_id "$concert_id"
  holder=${holder:-${SYMPHONY_HOLDER:-${USER:-worker}-$$}}

  symphony_with_lock "claim-next concert ${concert_id}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    -- claim-next "$concert_id" "$holder" "$remote" "$json_out" "$issue_raw"
}

# Refuses `claim-next --issue` with exit 1: every violated rule on stderr, plus one JSON
# object on stdout under --json so a coordinator can branch on .rule.
refuse_named_claim() {
  local concert_id=$1 issue=$2 violations_json=$3 json_out=$4
  local summary
  summary=$(jq -r 'map("\(.rule) (\(.detail))") | join("; ")' <<<"$violations_json")
  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --arg issue "$issue" \
      --argjson violations "$violations_json" \
      '{event: "claim-refused", concert_id: $cid, issue: $issue, rule: $violations[0].rule, violations: $violations}'
  fi
  die "claim-next refused for ${issue} in concert '${concert_id}': ${summary}" 1
}

locked_claim_next() {
  local concert_id=$1 holder=$2 remote_arg=$3 json_out=$4 issue_raw=$5

  local state_ref dag_ref state_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")

  local state_json dag_container
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")

  # Fail closed when saved DAG lacks required Taskalisk admission evidence (holds/meters/dispatch holds).
  local adm_complete adm_reason
  adm_complete=$(jq -r 'if (.admission.complete == true) then "true" else "false" end' <<<"$dag_container")
  if [[ $adm_complete != "true" ]]; then
    adm_reason=$(jq -r '.admission.reason // "missing Taskalisk plan admission metadata"' <<<"$dag_container")
    die "claim-next refused for concert '${concert_id}': ${adm_reason}" 1
  fi

  local remote=$remote_arg
  if [[ -z $remote ]]; then
    remote=$(jq -r '.remote // empty' <<<"$state_json")
  fi
  if [[ -n $remote ]]; then
    if ! git remote get-url "$remote" >/dev/null 2>&1; then
      die "claim-next: git remote not found: ${remote}" 1
    fi
  fi

  local wt_dir active_branch now
  wt_dir=$(jq -r '.worktrees_dir' <<<"$state_json")
  active_branch=$(jq -r '.active_train.branch' <<<"$state_json")
  now=$(symphony_now_iso)

  local other_merged
  other_merged=$(list_other_concerts_merged_json "$concert_id")

  local max_attempts=1
  if [[ -n $remote ]]; then
    max_attempts=10
  fi

  local attempt=0 claimed_json="" named_issue=""
  for ((attempt = 0; attempt < max_attempts; attempt++)); do
    local rem_adm_oid="$SYMPHONY_ZERO_OID"
    if [[ -n $remote ]]; then
      # Fetch remote admission ledger BEFORE fetching claims so any claim published
      # prior to this admission OID is guaranteed to be visible in remote claims.
      rem_adm_oid=$(remote_fetch_admission "$remote")
      remote_fetch_claims "$remote"
    fi

    local all_claims details_json frontier_json withheld_json
    all_claims=$(list_all_claims_json "$remote")
    details_json=$(compute_frontier_details_json "$dag_container" "$state_json" "$all_claims" "$other_merged")
    frontier_json=$(jq -c '.eligible' <<<"$details_json")
    withheld_json=$(jq -c '.withheld' <<<"$details_json")

    # With --issue, the named task is the only candidate, and only if it is eligible.
    if [[ -n $issue_raw ]]; then
      named_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")
      local named_key
      named_key=$(normalize_issue_key "$named_issue")
      frontier_json=$(jq -c --arg key "$named_key" '
        map(select((.id | split("#")) as $p | "\($p[0] | ascii_downcase)#\($p[1] | tonumber? // $p[1])" == $key))
      ' <<<"$frontier_json")
      if [[ $frontier_json == "[]" ]]; then
        local violations_json
        violations_json=$(explain_inadmissible_json "$dag_container" "$state_json" "$all_claims" "$other_merged" "$details_json" "$named_issue")
        refuse_named_claim "$concert_id" "$named_issue" "$violations_json" "$json_out"
      fi
    fi

    local count
    count=$(jq 'length' <<<"$frontier_json")
    if ((count == 0)); then
      local withheld_count
      withheld_count=$(jq 'length' <<<"$withheld_json")
      if ((withheld_count > 0)); then
        local withheld_summary
        withheld_summary=$(jq -r 'map("\(.id) (\(.reasons | join("; ")))") | join(", ")' <<<"$withheld_json")
        die "no claimable tasks on frontier for concert '${concert_id}'; withheld ready tasks: ${withheld_summary}" 1
      fi
      die "no claimable tasks on frontier for concert '${concert_id}'" 1
    fi

    local idx=0 remote_conflict=0
    for ((idx = 0; idx < count; idx++)); do
      local cand_id cand_num cand_title cand_holds cand_meters
      cand_id=$(jq -r --argjson i "$idx" '.[$i].id' <<<"$frontier_json")
      cand_num=$(jq -r --argjson i "$idx" '.[$i].issue_num' <<<"$frontier_json")
      cand_title=$(jq -r --argjson i "$idx" '.[$i].title' <<<"$frontier_json")
      cand_holds=$(jq -c --argjson i "$idx" '.[$i].holds // []' <<<"$frontier_json")
      cand_meters=$(jq -c --argjson i "$idx" '.[$i].meters // []' <<<"$frontier_json")

      # Guard against both qualified claim refs and legacy numeric claim refs during upgrade.
      local existing_cref=""
      existing_cref=$(find_claim_ref_for_issue "$cand_id")
      if [[ -n $existing_cref ]]; then
        continue
      fi

      local cref branch worktree
      cref=$(claim_ref "$cand_id")
      branch=$(issue_branch_name "$concert_id" "$cand_id")
      worktree=$(issue_worktree_path "$wt_dir" "$concert_id" "$cand_id")

      local payload
      payload=$(jq -n \
        --arg issue "$cand_id" \
        --argjson issue_num "$cand_num" \
        --arg title "$cand_title" \
        --arg concert_id "$concert_id" \
        --arg holder "$holder" \
        --arg claim_ref "$cref" \
        --arg branch "$branch" \
        --arg worktree "$worktree" \
        --arg claimed_at "$now" \
        --arg base_train "$active_branch" \
        --argjson holds "$cand_holds" \
        --argjson meters "$cand_meters" \
        '{
          schema_version: 2,
          issue: $issue,
          issue_num: $issue_num,
          title: $title,
          concert_id: $concert_id,
          holder: $holder,
          claim_ref: $claim_ref,
          branch: $branch,
          worktree: $worktree,
          holds: $holds,
          meters: $meters,
          claimed_at: $claimed_at,
          base_train: $base_train
        }')

      local claim_oid=""
      claim_oid=$(ref_try_create_json_cas "$cref" "$payload" "symphony(${concert_id}): claim ${cand_id} by ${holder}")
      if [[ -z $claim_oid ]]; then
        continue
      fi

      if [[ -n $remote ]]; then
        local push_res
        push_res=$(remote_try_push_claim_with_admission_cas \
          "$remote" \
          "$cref" \
          "$payload" \
          "$rem_adm_oid" \
          "symphony(${concert_id}): admit ${cand_id} by ${holder}")
        if [[ $push_res != "ok" ]]; then
          git update-ref -d "$cref" "$claim_oid" >/dev/null 2>&1 || true
          remote_conflict=1
          break
        fi
      fi

      mkdir -p -- "${wt_dir}/${concert_id}"
      git worktree prune 2>/dev/null || true
      local resumed_branch="false"
      if git show-ref --verify --quiet "refs/heads/${branch}"; then
        resumed_branch="true"
        local existing_wt=""
        existing_wt=$(find_worktree_for_branch "$branch")
        if [[ -n $existing_wt ]]; then
          worktree=$existing_wt
        else
          git worktree add --quiet "$worktree" "$branch"
        fi
      else
        git worktree add --quiet -b "$branch" "$worktree" "$active_branch"
      fi

      local new_state new_epoch
      new_state=$(jq --arg now "$now" '.epoch += 1 | .updated_at = $now' <<<"$state_json")
      new_epoch=$(jq -r '.epoch' <<<"$new_state")
      ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): claimed ${cand_id} epoch=${new_epoch}" >/dev/null

      claimed_json=$(jq \
        --argjson epoch "$new_epoch" \
        --argjson resumed "$resumed_branch" \
        --arg worktree "$worktree" \
        '. + {event: "claim-next", epoch: $epoch, resumed_branch: $resumed, worktree: $worktree}' \
        <<<"$payload")
      break
    done

    if [[ -n $claimed_json ]]; then
      break
    fi
    if ((remote_conflict == 0)); then
      break
    fi
  done

  if [[ -z $claimed_json ]]; then
    if [[ -n $named_issue ]]; then
      refuse_named_claim "$concert_id" "$named_issue" \
        '[{"rule": "claim-contention", "detail": "another worker or clone changed the claim or admission refs concurrently; retry"}]' \
        "$json_out"
    fi
    die "all frontier candidates were claimed concurrently for concert '${concert_id}'" 1
  fi

  if ((json_out)); then
    printf '%s\n' "$claimed_json"
  else
    jq -r '
      "Claimed \(.issue) (epoch \(.epoch))",
      "  holder:     \(.holder)",
      "  branch:     \(.branch) (resumed=\(.resumed_branch))",
      "  worktree:   \(.worktree)",
      "  base_train: \(.base_train)"
    ' <<<"$claimed_json"
  fi
}

cmd_merge_to_train() {
  local concert_id="" issue_raw="" branch="" remote="" train_max="${SYMPHONY_TRAIN_MAX:-5}" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --branch) require_value "$1" "$#"; branch=$2; shift 2 ;;
      --remote) require_value "$1" "$#"; remote=$2; shift 2 ;;
      --train-max) require_value "$1" "$#"; train_max=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony merge-to-train --concert <id> --issue <owner/repo#N|N> [--branch <branch>] [--remote <name>] [--train-max <n>] [--json]\n'
        return 0
        ;;
      *) die_usage "merge-to-train: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "merge-to-train: --concert is required"
  [[ -n $issue_raw ]] || die_usage "merge-to-train: --issue is required"
  validate_concert_id "$concert_id"
  validate_positive_int "--train-max" "$train_max"
  extract_issue_num "$issue_raw" >/dev/null

  enter_stable_cwd
  symphony_with_lock "merge-to-train${concert_id} ${issue_raw}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    -- merge-to-train "$concert_id" "$issue_raw" "$branch" "$remote" "$train_max" "$json_out"
}

locked_merge_to_train() {
  local concert_id=$1 issue_raw=$2 branch_arg=$3 remote_arg=$4 train_max=$5 json_out=$6

  local state_ref dag_ref state_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")

  local state_json dag_container
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")

  local remote=${remote_arg:-$(jq -r '.remote // empty' <<<"$state_json")}
  local before_claims other_merged
  before_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")

  local canonical_issue issue_num
  canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$before_claims" "$issue_raw")
  issue_num=$(extract_issue_num "$canonical_issue")

  local cref claim_oid claim_json
  cref=$(find_claim_ref_for_issue "$canonical_issue")
  if [[ -z $cref ]]; then
    die "issue '${canonical_issue}' is not currently claimed" 1
  fi
  claim_oid=$(ref_oid "$cref")
  claim_json=$(ref_read_json_or_die "$cref" "issue '${canonical_issue}' is not currently claimed")

  local claim_concert
  claim_concert=$(jq -r '.concert_id' <<<"$claim_json")
  if [[ $claim_concert != "$concert_id" ]]; then
    die "issue '${canonical_issue}' is claimed by concert '${claim_concert}', not '${concert_id}'" 1
  fi

  local branch task_wt
  branch=${branch_arg:-$(jq -r '.branch' <<<"$claim_json")}
  task_wt=$(jq -r '.worktree // empty' <<<"$claim_json")

  # Refuse boarding stale downstream work while an ejection hold or unsatisfied prerequisite exists.
  # Preserve the worker's claim, branch, and worktree untouched.
  local hold_reason
  hold_reason=$(jq -r --arg id "$canonical_issue" '
    def norm_id($s):
      ($s | tostring) as $str
      | if ($str | contains("#")) then
          ($str | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($str | ascii_downcase)
        end;
    (norm_id($id)) as $nid
    | (.ejection_holds // {})
    | to_entries
    | map(select(norm_id(.key) == $nid))
    | .[0].value.reason // empty
  ' <<<"$state_json")
  if [[ -n $hold_reason ]]; then
    printf 'git-symphony: refusing to board %s: active ejection hold (%s)\n' "$canonical_issue" "$hold_reason" >&2 || :
    printf '  Your claim, branch (%s), and worktree (%s) have been preserved.\n' "$branch" "$task_wt" >&2 || :
    printf '  Recovery: once prerequisites are restored and your branch is revalidated, run: git symphony reconcile --concert %s --issue %s (or park / reclaim).\n' "$concert_id" "$canonical_issue" >&2 || :
    exit 1
  fi

  local prereq_check prereq_ok
  prereq_check=$(check_prereqs_satisfied_json "$dag_container" "$state_json" "$canonical_issue")
  prereq_ok=$(jq -r '.ok' <<<"$prereq_check")
  if [[ $prereq_ok != "true" ]]; then
    local unsat_csv
    unsat_csv=$(jq -r '.unsatisfied | join(", ")' <<<"$prereq_check")
    printf 'git-symphony: refusing to board %s: unsatisfied or held prerequisite(s): %s\n' "$canonical_issue" "$unsat_csv" >&2 || :
    printf '  Your claim, branch (%s), and worktree (%s) have been preserved.\n' "$branch" "$task_wt" >&2 || :
    exit 1
  fi

  if ! git show-ref --verify --quiet "refs/heads/${branch}"; then
    die "merge-to-train: branch does not exist: ${branch}" 1
  fi

  local train_slug train_branch train_wt wt_dir
  train_slug=$(jq -r '.active_train.slug' <<<"$state_json")
  train_branch=$(jq -r '.active_train.branch' <<<"$state_json")
  train_wt=$(jq -r '.active_train.worktree' <<<"$state_json")
  wt_dir=$(jq -r '.worktrees_dir' <<<"$state_json")

  if [[ ! -d $train_wt ]]; then
    die "merge-to-train: active train worktree missing at ${train_wt} (run 'symphony resume --concert ${concert_id}')" 1
  fi

  local dirty_status
  dirty_status=$(git -C "$train_wt" status --porcelain)
  if [[ -n $dirty_status ]]; then
    die "merge-to-train: active train worktree ${train_wt} is not clean" 1
  fi

  local before_train_sha task_tip_sha
  before_train_sha=$(git -C "$train_wt" rev-parse --verify HEAD)
  task_tip_sha=$(git rev-parse --verify "refs/heads/${branch}^{commit}")

  local pending_ref pending_oid recovered_merge_sha=""
  pending_ref=$(concert_pending_merge_ref "$concert_id" "$canonical_issue")
  pending_oid=$(ref_oid "$pending_ref")

  local merge_msg="symphony(${concert_id}): board ${canonical_issue} (${branch})"
  local norm_canonical
  norm_canonical=$(normalize_issue_key "$canonical_issue")

  # If a prior merge-to-train for this exact (concert, train, issue, branch, tip) committed
  # its merge onto the train but stopped before persisting state_ref, verify the exact merge
  # commit against the write-ahead intent ref and finish persistence without re-merging.
  if [[ $pending_oid != "$SYMPHONY_ZERO_OID" ]]; then
    local pending_json="" p_cid="" p_train="" p_issue="" p_branch="" p_before="" p_tip="" p_msg=""
    if pending_json=$(git show "${pending_ref}:payload.json" 2>/dev/null); then
      p_cid=$(jq -r '.concert_id // empty' <<<"$pending_json")
      p_train=$(jq -r '.train // empty' <<<"$pending_json")
      p_issue=$(jq -r '.issue // empty' <<<"$pending_json")
      p_branch=$(jq -r '.branch // empty' <<<"$pending_json")
      p_before=$(jq -r '.before_train_sha // empty' <<<"$pending_json")
      p_tip=$(jq -r '.task_tip_sha // empty' <<<"$pending_json")
      p_msg=$(jq -r '.merge_msg // empty' <<<"$pending_json")
      local p_norm=""
      if [[ -n $p_issue ]]; then
        p_norm=$(normalize_issue_key "$p_issue")
      fi
      if [[ $p_cid == "$concert_id" && $p_train == "$train_slug" && $p_norm == "$norm_canonical" && $p_branch == "$branch" && $p_tip == "$task_tip_sha" && -n $p_before ]]; then
        if git -C "$train_wt" merge-base --is-ancestor "$task_tip_sha" "$before_train_sha"; then
          local cand_list="" cand="" match_count=0 matched_sha=""
          cand_list=$(git -C "$train_wt" rev-list --merges "${p_before}..HEAD" 2>/dev/null || true)
          while IFS= read -r cand; do
            [[ -n $cand ]] || continue
            local c_p1="" c_p2="" c_p3="" c_sub="" already_recorded=""
            c_p1=$(git -C "$train_wt" rev-parse --verify "${cand}^1" 2>/dev/null || true)
            c_p2=$(git -C "$train_wt" rev-parse --verify "${cand}^2" 2>/dev/null || true)
            c_p3=$(git -C "$train_wt" rev-parse --verify "${cand}^3" 2>/dev/null || true)
            c_sub=$(git -C "$train_wt" show -s --format='%s' "$cand" 2>/dev/null || true)
            if [[ $c_p1 == "$p_before" && $c_p2 == "$p_tip" && -z $c_p3 && $c_sub == "$p_msg" ]]; then
              already_recorded=$(jq -r --arg s "$train_slug" --arg sha "$cand" '
                ((.train_issues[$s] // []) | any((.merge_sha // "") == $sha))
                or ((.ejected_tasks // []) | any((.merge_sha // "") == $sha))
              ' <<<"$state_json")
              if [[ $already_recorded != "true" ]]; then
                match_count=$((match_count + 1))
                matched_sha=$cand
              fi
            fi
          done <<<"$cand_list"
          if ((match_count == 1)); then
            recovered_merge_sha=$matched_sha
          fi
        else
          # Prior attempt stopped before git merge committed; clear stale intent and proceed.
          git update-ref -d "$pending_ref" "$pending_oid" >/dev/null 2>&1 || true
          pending_oid="$SYMPHONY_ZERO_OID"
        fi
      fi
    fi
  fi

  local frontier_before
  frontier_before=$(compute_frontier_json "$dag_container" "$state_json" "$before_claims" "$other_merged")

  local merge_sha=""
  if [[ -n $recovered_merge_sha ]]; then
    merge_sha=$recovered_merge_sha
  else
    if git -C "$train_wt" merge-base --is-ancestor "$task_tip_sha" "$before_train_sha"; then
      if [[ $task_tip_sha == "$before_train_sha" ]]; then
        printf 'git-symphony: refusing no-op merge-to-train for %s: branch %s (%s) is already at train %s HEAD (%s) with no new commits\n' \
          "$canonical_issue" "$branch" "${task_tip_sha:0:10}" "$train_branch" "${before_train_sha:0:10}" >&2 || :
      else
        printf 'git-symphony: refusing no-op merge-to-train for %s: branch %s (%s) is already an ancestor of train %s (%s) with no unboarded commits\n' \
          "$canonical_issue" "$branch" "${task_tip_sha:0:10}" "$train_branch" "${before_train_sha:0:10}" >&2 || :
      fi
      printf '  Your claim, branch (%s), and worktree (%s) have been preserved (including any uncommitted edits).\n' "$branch" "$task_wt" >&2 || :
      printf '  Recovery: commit your changes on %s (or if re-boarding an ejected task, restore its patch in a new commit) and retry merge-to-train.\n' "$branch" >&2 || :
      exit 1
    fi

    # Record write-ahead boarding intent before mutating train_wt so an interruption between
    # git merge and state_ref persistence can be cryptographically verified and completed on retry.
    local intent_now intent_json
    intent_now=$(symphony_now_iso)
    intent_json=$(jq -n \
      --arg cid "$concert_id" \
      --arg train "$train_slug" \
      --arg train_branch "$train_branch" \
      --arg issue "$canonical_issue" \
      --arg branch "$branch" \
      --arg before "$before_train_sha" \
      --arg tip "$task_tip_sha" \
      --arg msg "$merge_msg" \
      --arg now "$intent_now" \
      '{
        schema_version: 1,
        concert_id: $cid,
        train: $train,
        train_branch: $train_branch,
        issue: $issue,
        branch: $branch,
        before_train_sha: $before,
        task_tip_sha: $tip,
        merge_msg: $msg,
        created_at: $now
      }')
    pending_oid=$(ref_write_json_cas "$pending_ref" "$intent_json" "$pending_oid" "symphony(${concert_id}): pending merge ${canonical_issue} onto ${train_branch}")

    if ! git -C "$train_wt" merge --no-ff --no-edit -m "$merge_msg" "$branch" >/dev/null 2>&1; then
      git -C "$train_wt" merge --abort >/dev/null 2>&1 || true
      git update-ref -d "$pending_ref" "$pending_oid" >/dev/null 2>&1 || true
      printf 'git-symphony: merge conflict boarding %s (%s) onto %s\n' "$canonical_issue" "$branch" "$train_branch" >&2 || :
      printf '  Train worktree %s was cleanly restored with git merge --abort.\n' "$train_wt" >&2 || :
      printf '  Recovery: merge %s into %s, resolve conflicts, re-run tests, and retry merge-to-train (or park).\n' "$train_branch" "$branch" >&2 || :
      exit 1
    fi

    local parent1_sha parent2_sha parent3_sha
    merge_sha=$(git -C "$train_wt" rev-parse --verify HEAD)
    parent1_sha=$(git -C "$train_wt" rev-parse --verify "${merge_sha}^1" 2>/dev/null || true)
    parent2_sha=$(git -C "$train_wt" rev-parse --verify "${merge_sha}^2" 2>/dev/null || true)
    parent3_sha=$(git -C "$train_wt" rev-parse --verify "${merge_sha}^3" 2>/dev/null || true)
    if [[ $merge_sha == "$before_train_sha" || $parent1_sha != "$before_train_sha" || $parent2_sha != "$task_tip_sha" || -n $parent3_sha ]]; then
      if [[ $merge_sha != "$before_train_sha" ]]; then
        local unwind_target=""
        if [[ $parent2_sha == "$task_tip_sha" && -z $parent3_sha && -n $parent1_sha ]]; then
          # Unwind only our merge commit onto its actual first parent so an external update
          # (such as a concurrent forward-merge of main) is never rewound.
          unwind_target=$parent1_sha
        elif [[ $parent1_sha == "$before_train_sha" ]]; then
          unwind_target=$before_train_sha
        fi
        if [[ -n $unwind_target ]]; then
          if git -C "$train_wt" update-ref HEAD "$unwind_target" "$merge_sha" >/dev/null 2>&1; then
            git -C "$train_wt" read-tree --reset -u HEAD >/dev/null 2>&1 || true
          fi
        fi
      fi
      git update-ref -d "$pending_ref" "$pending_oid" >/dev/null 2>&1 || true
      die "merge-to-train refused for ${canonical_issue}: merge did not produce a two-parent commit (${before_train_sha:0:10}, ${task_tip_sha:0:10}); got ${merge_sha:0:10}" 1
    fi
  fi

  local now new_state new_epoch
  now=$(symphony_now_iso)

  new_state=$(jq \
    --arg id "$canonical_issue" \
    --argjson num "$issue_num" \
    --arg slug "$train_slug" \
    --arg br "$branch" \
    --arg sha "$merge_sha" \
    --arg now "$now" \
    '
    def norm_id($s):
      ($s | tostring) as $str
      | if ($str | contains("#")) then
          ($str | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($str | ascii_downcase)
        end;
    (norm_id($id)) as $nid
    | .epoch += 1
    | .updated_at = $now
    | .merged_tasks = (if ((.merged_tasks // []) | any(norm_id(.) == $nid)) then .merged_tasks else (.merged_tasks // []) + [$id] end)
    | .train_issues[$slug] = ((.train_issues[$slug] // []) + [{issue: $id, issue_num: $num, branch: $br, merge_sha: $sha, merged_at: $now}])
    ' <<<"$state_json")

  new_epoch=$(jq -r '.epoch' <<<"$new_state")
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): merged ${canonical_issue} to ${train_branch} epoch=${new_epoch}" >/dev/null
  if [[ $pending_oid != "$SYMPHONY_ZERO_OID" ]]; then
    git update-ref -d "$pending_ref" "$pending_oid" >/dev/null 2>&1 || true
  fi
  ref_delete_cas "$cref" "$claim_oid"

  if [[ -n $remote ]]; then
    remote_try_delete_claim_cas "$remote" "$cref" "$claim_oid" "$canonical_issue"
  fi

  # Tidy managed task worktree if clean, keeping branch ref for history/debugging until cleanup.
  local managed_root="${wt_dir}/${concert_id}"
  if [[ -n $task_wt && $task_wt == "${managed_root}/"* && -d $task_wt ]]; then
    local task_dirty
    task_dirty=$(git -C "$task_wt" status --porcelain 2>/dev/null || true)
    if [[ -z $task_dirty ]]; then
      validate_safe_managed_path "$task_wt" "$managed_root"
      git worktree remove "$task_wt" >/dev/null 2>&1 || true
    fi
  fi

  local after_claims details_after frontier_after withheld_after
  after_claims=$(list_all_claims_json "$remote")
  details_after=$(compute_frontier_details_json "$dag_container" "$new_state" "$after_claims" "$other_merged")
  frontier_after=$(jq -c '.eligible' <<<"$details_after")
  withheld_after=$(jq -c '.withheld' <<<"$details_after")

  local result_json
  result_json=$(jq -n \
    --arg cid "$concert_id" \
    --arg issue "$canonical_issue" \
    --arg train "$train_slug" \
    --arg train_branch "$train_branch" \
    --arg branch "$branch" \
    --arg sha "$merge_sha" \
    --argjson epoch "$new_epoch" \
    --argjson before "$frontier_before" \
    --argjson after "$frontier_after" \
    --argjson withheld "$withheld_after" \
    --argjson state "$new_state" \
    --argjson claims "$after_claims" \
    --argjson train_max "$train_max" \
    '
    ($before | map(.id)) as $before_ids
    | [$after[] | select(.id as $x | ($before_ids | index($x)) == null)] as $unlocked
    | ($state.train_issues[$train] // [] | length) as $boarded_count
    | ([$claims[] | select(.concert_id == $cid)] | length) as $remaining_claims
    | (($boarded_count >= $train_max) or (($after | length) == 0 and $remaining_claims == 0)) as $ready
    | {
        event: "merge-to-train",
        concert_id: $cid,
        issue: $issue,
        train: $train,
        train_branch: $train_branch,
        branch: $branch,
        merge_sha: $sha,
        epoch: $epoch,
        newly_unlocked: $unlocked,
        frontier_remaining: ($after | length),
        withheld_count: ($withheld | length),
        train_issue_count: $boarded_count,
        train_ready_to_depart: $ready
      }
    ')

  if ((json_out)); then
    printf '%s\n' "$result_json"
  else
    jq -r '
      "Boarded \(.issue) onto \(.train_branch) at \(.merge_sha[0:10]) (epoch \(.epoch))",
      "  train_issue_count:     \(.train_issue_count)",
      "  newly_unlocked:        \(.newly_unlocked | map(.id) | join(", ") | if . == "" then "none" else . end)",
      "  frontier_remaining:    \(.frontier_remaining) (withheld: \(.withheld_count))",
      "  train_ready_to_depart: \(.train_ready_to_depart)"
    ' <<<"$result_json"
  fi
}

cmd_park() {
  local concert_id="" issue_raw="" kind="" reason="" evidence_file="" remote="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --kind) require_value "$1" "$#"; kind=$2; shift 2 ;;
      --reason) require_value "$1" "$#"; reason=$2; shift 2 ;;
      --evidence) require_value "$1" "$#"; evidence_file=$2; shift 2 ;;
      --remote) require_value "$1" "$#"; remote=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony park --concert <id> --issue <owner/repo#N|N> --kind <failed|missing-edge|new-task|blocked> --reason <text> [--evidence <file>] [--remote <name>] [--json]\n'
        return 0
        ;;
      *) die_usage "park: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "park: --concert is required"
  [[ -n $issue_raw ]] || die_usage "park: --issue is required"
  [[ -n $kind ]] || die_usage "park: --kind is required"
  [[ -n $reason ]] || die_usage "park: --reason is required"
  validate_concert_id "$concert_id"
  validate_discovery_kind "$kind"
  extract_issue_num "$issue_raw" >/dev/null
  if [[ -n $evidence_file && ! -r $evidence_file ]]; then
    die_usage "park: evidence file not readable: ${evidence_file}"
  fi

  symphony_with_lock "park ${concert_id} ${issue_raw}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    "symphony/concerts/${concert_id}/discoveries" \
    -- park "$concert_id" "$issue_raw" "$kind" "$reason" "$evidence_file" "$remote" "$json_out"
}

locked_park() {
  local concert_id=$1 issue_raw=$2 kind=$3 reason=$4 evidence_file=$5 remote_arg=$6 json_out=$7

  local state_ref dag_ref disc_ref
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")

  local state_oid disc_oid
  state_oid=$(ref_oid "$state_ref")
  disc_oid=$(ref_oid "$disc_ref")

  local state_json dag_container disc_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")
  disc_json=$(ref_read_json_or_die "$disc_ref" "discoveries ref missing for concert '${concert_id}'")

  local remote=${remote_arg:-$(jq -r '.remote // empty' <<<"$state_json")}
  local all_claims
  all_claims=$(list_all_claims_json "$remote")

  local canonical_issue issue_num
  canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")
  issue_num=$(extract_issue_num "$canonical_issue")

  local cref="" claim_oid="$SYMPHONY_ZERO_OID" branch="" worktree="" has_claim=0
  cref=$(find_claim_ref_for_issue "$canonical_issue")
  if [[ -n $cref ]]; then
    claim_oid=$(ref_oid "$cref")
    local claim_json claim_concert
    claim_json=$(ref_read_json_or_die "$cref" "claim ref missing for ${canonical_issue}")
    claim_concert=$(jq -r '.concert_id' <<<"$claim_json")
    if [[ $claim_concert != "$concert_id" ]]; then
      die "park: issue '${canonical_issue}' is claimed by concert '${claim_concert}', not '${concert_id}'" 1
    fi
    branch=$(jq -r '.branch // empty' <<<"$claim_json")
    worktree=$(jq -r '.worktree // empty' <<<"$claim_json")
    has_claim=1
  fi

  local evidence_text=""
  if [[ -n $evidence_file ]]; then
    evidence_text=$(head -c 16384 -- "$evidence_file")
  fi

  local now seq ticket_id
  now=$(symphony_now_iso)
  seq=$(jq -r '.next_seq // 1' <<<"$disc_json")
  printf -v ticket_id 'D-%03d' "$seq"

  local ticket_json
  ticket_json=$(jq -n \
    --arg id "$ticket_id" \
    --arg issue "$canonical_issue" \
    --argjson num "$issue_num" \
    --arg kind "$kind" \
    --arg reason "$reason" \
    --arg evidence "$evidence_text" \
    --arg branch "$branch" \
    --arg now "$now" \
    '{
      id: $id,
      issue: $issue,
      issue_num: $num,
      kind: $kind,
      reason: $reason,
      evidence: (if ($evidence | length) > 0 then $evidence else null end),
      branch: (if ($branch | length) > 0 then $branch else null end),
      status: "open",
      created_at: $now,
      resolved_at: null,
      resolution: null
    }')

  local new_disc new_state new_epoch
  new_disc=$(jq --argjson t "$ticket_json" '.next_seq = ((.next_seq // 1) + 1) | .tickets += [$t]' <<<"$disc_json")
  new_state=$(jq \
    --arg id "$canonical_issue" \
    --argjson num "$issue_num" \
    --arg kind "$kind" \
    --arg reason "$reason" \
    --arg branch "$branch" \
    --arg worktree "$worktree" \
    --arg tid "$ticket_id" \
    --arg now "$now" \
    '
    def norm_id($s):
      ($s | tostring) as $str
      | if ($str | contains("#")) then
          ($str | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($str | ascii_downcase)
        end;
    (norm_id($id)) as $nid
    | .epoch += 1
    | .updated_at = $now
    | .ejection_holds = (
        (.ejection_holds // {})
        | with_entries(select((norm_id(.key) == $nid and (.value.status // "") == "claimed") | not))
      )
    | .parked_tasks[$id] = {
        issue: $id,
        issue_num: $num,
        kind: $kind,
        reason: $reason,
        branch: (if ($branch | length) > 0 then $branch else null end),
        worktree: (if ($worktree | length) > 0 then $worktree else null end),
        ticket_id: $tid,
        parked_at: $now
      }
    ' <<<"$state_json")

  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_write_json_cas "$disc_ref" "$new_disc" "$disc_oid" "symphony(${concert_id}): discovery ${ticket_id} (${kind}) for ${canonical_issue}" >/dev/null
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): park ${canonical_issue} epoch=${new_epoch}" >/dev/null

  if ((has_claim)); then
    ref_delete_cas "$cref" "$claim_oid"
    if [[ -n $remote ]]; then
      remote_try_delete_claim_cas "$remote" "$cref" "$claim_oid" "$canonical_issue"
    fi
  fi

  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --argjson epoch "$new_epoch" \
      --argjson ticket "$ticket_json" \
      '{event: "park", concert_id: $cid, epoch: $epoch, ticket: $ticket}'
  else
    printf 'Parked %s in concert %s (ticket %s, kind %s, epoch %s)\n' \
      "$canonical_issue" "$concert_id" "$ticket_id" "$kind" "$new_epoch"
  fi
}

cmd_unpark() {
  local concert_id="" issue_raw="" reason="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --reason) require_value "$1" "$#"; reason=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony unpark --concert <id> --issue <owner/repo#N|N> [--reason <text>] [--json]\n'
        return 0
        ;;
      *) die_usage "unpark: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "unpark: --concert is required"
  [[ -n $issue_raw ]] || die_usage "unpark: --issue is required"
  validate_concert_id "$concert_id"
  extract_issue_num "$issue_raw" >/dev/null

  symphony_with_lock "unpark ${concert_id} ${issue_raw}" \
    "symphony/concerts/${concert_id}/state" \
    -- unpark "$concert_id" "$issue_raw" "$reason" "$json_out"
}

locked_unpark() {
  local concert_id=$1 issue_raw=$2 reason=$3 json_out=$4

  local state_ref dag_ref state_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")

  local state_json dag_container
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")

  local all_claims
  all_claims=$(list_all_claims_json "")
  local canonical_issue
  canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")

  if ! jq -e --arg id "$canonical_issue" '
    def norm_id($s):
      ($s | tostring) as $str
      | if ($str | contains("#")) then
          ($str | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($str | ascii_downcase)
        end;
    (norm_id($id)) as $nid
    | (.parked_tasks // {}) | keys | any(norm_id(.) == $nid)
  ' >/dev/null <<<"$state_json"; then
    die "unpark: issue '${canonical_issue}' is not parked in concert '${concert_id}'" 1
  fi

  local now new_state new_epoch
  now=$(symphony_now_iso)
  new_state=$(jq --arg id "$canonical_issue" --arg now "$now" '
    def norm_id($s):
      ($s | tostring) as $str
      | if ($str | contains("#")) then
          ($str | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($str | ascii_downcase)
        end;
    (norm_id($id)) as $nid
    | .epoch += 1
    | .updated_at = $now
    | .parked_tasks = ((.parked_tasks // {}) | with_entries(select(norm_id(.key) != $nid)))
  ' <<<"$state_json")
  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): unpark ${canonical_issue} epoch=${new_epoch}" >/dev/null

  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --arg issue "$canonical_issue" \
      --arg reason "$reason" \
      --argjson epoch "$new_epoch" \
      '{event: "unpark", concert_id: $cid, issue: $issue, reason: (if ($reason | length) > 0 then $reason else null end), epoch: $epoch}'
  else
    printf 'Unparked %s in concert %s (epoch %s)\n' "$canonical_issue" "$concert_id" "$new_epoch"
  fi
}

cmd_reclaim() {
  local concert_id="" issue_raw="" reason="" remote="" force=0 json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --reason) require_value "$1" "$#"; reason=$2; shift 2 ;;
      --remote) require_value "$1" "$#"; remote=$2; shift 2 ;;
      --force) force=1; shift ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony reclaim --concert <id> --issue <owner/repo#N|N> [--reason <text>] [--remote <name>] [--force] [--json]\n'
        return 0
        ;;
      *) die_usage "reclaim: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "reclaim: --concert is required"
  [[ -n $issue_raw ]] || die_usage "reclaim: --issue is required"
  validate_concert_id "$concert_id"
  extract_issue_num "$issue_raw" >/dev/null

  enter_stable_cwd
  symphony_with_lock "reclaim${concert_id} ${issue_raw}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    -- reclaim "$concert_id" "$issue_raw" "$reason" "$remote" "$force" "$json_out"
}

locked_reclaim() {
  local concert_id=$1 issue_raw=$2 reason=$3 remote_arg=$4 force=$5 json_out=$6

  local state_ref dag_ref state_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")

  local state_json dag_container
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")

  local remote=${remote_arg:-$(jq -r '.remote // empty' <<<"$state_json")}
  local all_claims
  all_claims=$(list_all_claims_json "$remote")

  local canonical_issue
  canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")

  local cref claim_oid claim_json
  cref=$(find_claim_ref_for_issue "$canonical_issue")
  if [[ -z $cref ]]; then
    die "reclaim: issue '${canonical_issue}' is not claimed" 1
  fi
  claim_oid=$(ref_oid "$cref")
  claim_json=$(ref_read_json_or_die "$cref" "reclaim: issue '${canonical_issue}' is not claimed")

  local claim_concert
  claim_concert=$(jq -r '.concert_id' <<<"$claim_json")
  if [[ $claim_concert != "$concert_id" ]]; then
    die "reclaim: issue '${canonical_issue}' belongs to concert '${claim_concert}', not '${concert_id}'" 1
  fi

  local issue_id branch wt wt_dir managed_root
  issue_id=$(jq -r '.issue' <<<"$claim_json")
  branch=$(jq -r '.branch // empty' <<<"$claim_json")
  wt=$(jq -r '.worktree // empty' <<<"$claim_json")
  wt_dir=$(jq -r '.worktrees_dir' <<<"$state_json")
  managed_root="${wt_dir}/${concert_id}"

  if [[ -n $wt && -d $wt ]]; then
    local dirty
    dirty=$(git -C "$wt" status --porcelain 2>/dev/null || true)
    if [[ -n $dirty && $force -eq 0 ]]; then
      die "reclaim: worktree ${wt} has uncommitted changes; commit/stash them or pass --force" 1
    fi
    if [[ $wt == "${managed_root}/"* ]]; then
      validate_safe_managed_path "$wt" "$managed_root"
      if ((force)); then
        git worktree remove --force "$wt"
      else
        git worktree remove "$wt"
      fi
    fi
  fi
  git worktree prune 2>/dev/null || true

  local now new_state new_epoch
  now=$(symphony_now_iso)
  new_state=$(jq --arg id "$issue_id" --arg now "$now" '
    def norm_id($s):
      ($s | tostring) as $str
      | if ($str | contains("#")) then
          ($str | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($str | ascii_downcase)
        end;
    (norm_id($id)) as $nid
    | .epoch += 1
    | .updated_at = $now
    | .ejection_holds = (
        (.ejection_holds // {})
        | with_entries(select((norm_id(.key) == $nid and (.value.status // "") == "claimed") | not))
      )
  ' <<<"$state_json")
  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_delete_cas "$cref" "$claim_oid"
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): reclaim ${issue_id} epoch=${new_epoch}" >/dev/null

  if [[ -n $remote ]]; then
    remote_try_delete_claim_cas "$remote" "$cref" "$claim_oid" "$issue_id"
  fi

  local branch_preserved="false"
  if [[ -n $branch ]] && git show-ref --verify --quiet "refs/heads/${branch}"; then
    branch_preserved="true"
  fi

  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --arg issue "$issue_id" \
      --arg branch "$branch" \
      --argjson branch_preserved "$branch_preserved" \
      --arg reason "$reason" \
      --argjson epoch "$new_epoch" \
      '{
        event: "reclaim",
        concert_id: $cid,
        issue: $issue,
        branch: $branch,
        branch_preserved: $branch_preserved,
        reason: (if ($reason | length) > 0 then $reason else null end),
        epoch: $epoch
      }'
  else
    printf 'Reclaimed %s in concert %s (epoch %s, branch %s preserved=%s)\n' \
      "$issue_id" "$concert_id" "$new_epoch" "$branch" "$branch_preserved"
  fi
}
