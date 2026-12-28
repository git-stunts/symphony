# shellcheck shell=bash
# Train Conductor & DAG Dispatcher commands:
# flip-train, mark-landed, eject, reconcile, discoveries, discovery-add, discovery-resolve.

cmd_flip_train() {
  local concert_id="" next_slug="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --next) require_value "$1" "$#"; next_slug=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony flip-train --concert <id> [--next <slug>] [--json]\n'
        return 0
        ;;
      *) die_usage "flip-train: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "flip-train: --concert is required"
  validate_concert_id "$concert_id"
  if [[ -n $next_slug ]]; then
    validate_slug "$next_slug"
  fi

  symphony_with_lock "flip-train concert ${concert_id}" \
    .git/ \
    "symphony/concerts/${concert_id}/state" \
    -- flip-train "$concert_id" "$next_slug" "$json_out"
}

locked_flip_train() {
  local concert_id=$1 next_slug=$2 json_out=$3

  local state_ref state_oid state_json
  state_ref=$(concert_state_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")

  local cur_slug cur_branch wt_dir
  cur_slug=$(jq -r '.active_train.slug' <<<"$state_json")
  cur_branch=$(jq -r '.active_train.branch' <<<"$state_json")
  wt_dir=$(jq -r '.worktrees_dir' <<<"$state_json")

  if [[ -z $next_slug ]]; then
    next_slug=$(next_train_slug "$cur_slug")
  fi
  validate_slug "$next_slug"

  local already_used
  already_used=$(jq -r --arg s "$next_slug" '
    ([.active_train.slug] + [.in_flight_trains[].slug] + [.landed_trains[].slug]) | index($s) != null
  ' <<<"$state_json")
  if [[ $already_used == "true" ]]; then
    die "flip-train: train slug '${next_slug}' already exists in concert '${concert_id}'" 1
  fi

  local next_branch="train/${concert_id}/${next_slug}"
  if git show-ref --verify --quiet "refs/heads/${next_branch}"; then
    die "flip-train: branch already exists: ${next_branch}" 1
  fi

  mkdir -p -- "${wt_dir}/${concert_id}"
  local next_wt="${wt_dir}/${concert_id}/train-${next_slug}"
  git worktree add --quiet -b "$next_branch" "$next_wt" "$cur_branch"

  local now new_state new_epoch
  now=$(symphony_now_iso)
  new_state=$(jq \
    --arg slug "$next_slug" \
    --arg branch "$next_branch" \
    --arg wt "$next_wt" \
    --arg base "$cur_branch" \
    --arg now "$now" \
    '
    .epoch += 1
    | .updated_at = $now
    | .in_flight_trains += [.active_train + {flipped_at: $now}]
    | .active_train = {
        slug: $slug,
        branch: $branch,
        worktree: $wt,
        base_ref: $base,
        adopted: false,
        created_at: $now
      }
    | .train_issues[$slug] = []
    ' <<<"$state_json")

  new_epoch=$(jq -r '.epoch' <<<"$new_state")
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): flip train ${cur_slug} -> ${next_slug} epoch=${new_epoch}" >/dev/null

  if ((json_out)); then
    local active_obj
    active_obj=$(jq '.active_train' <<<"$new_state")
    jq -n \
      --arg cid "$concert_id" \
      --argjson epoch "$new_epoch" \
      --arg prev_slug "$cur_slug" \
      --arg prev_branch "$cur_branch" \
      --argjson active "$active_obj" \
      '{
        event: "flip-train",
        concert_id: $cid,
        epoch: $epoch,
        in_flight: {slug: $prev_slug, branch: $prev_branch},
        active_train: $active
      }'
  else
    printf 'Flipped concert %s train: %s -> %s (epoch %s)\n' "$concert_id" "$cur_branch" "$next_branch" "$new_epoch"
    printf '  in_flight:    %s\n' "$cur_branch"
    printf '  active_train: %s (%s)\n' "$next_branch" "$next_wt"
  fi
}

cmd_mark_landed() {
  local concert_id="" train_raw="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --train) require_value "$1" "$#"; train_raw=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony mark-landed --concert <id> --train <slug> [--json]\n'
        return 0
        ;;
      *) die_usage "mark-landed: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "mark-landed: --concert is required"
  [[ -n $train_raw ]] || die_usage "mark-landed: --train is required"
  validate_concert_id "$concert_id"

  local train_slug
  train_slug=$(normalize_train_slug "$concert_id" "$train_raw")

  symphony_with_lock "mark-landed ${concert_id}/${train_slug}" \
    "symphony/concerts/${concert_id}/state" \
    -- mark-landed "$concert_id" "$train_slug" "$json_out"
}

locked_mark_landed() {
  local concert_id=$1 train_slug=$2 json_out=$3

  local state_ref state_oid state_json
  state_ref=$(concert_state_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")

  local in_flight_match active_match already_landed
  in_flight_match=$(jq --arg s "$train_slug" '[.in_flight_trains[] | select(.slug == $s)] | length' <<<"$state_json")
  active_match=$(jq --arg s "$train_slug" 'if .active_train.slug == $s then 1 else 0 end' <<<"$state_json")
  already_landed=$(jq --arg s "$train_slug" '[.landed_trains[] | select(.slug == $s)] | length' <<<"$state_json")

  if ((already_landed > 0)); then
    die "mark-landed: train '${train_slug}' is already marked landed in concert '${concert_id}'" 1
  fi
  if ((in_flight_match == 0 && active_match == 0)); then
    die "mark-landed: train '${train_slug}' not found in concert '${concert_id}'" 1
  fi

  local now new_state new_epoch
  now=$(symphony_now_iso)
  if ((in_flight_match > 0)); then
    new_state=$(jq --arg s "$train_slug" --arg now "$now" '
      (.in_flight_trains | map(select(.slug == $s)) | .[0]) as $t
      | .epoch += 1
      | .updated_at = $now
      | .in_flight_trains = [.in_flight_trains[] | select(.slug != $s)]
      | .landed_trains += [$t + {landed_at: $now}]
    ' <<<"$state_json")
  else
    new_state=$(jq --arg now "$now" '
      .epoch += 1
      | .updated_at = $now
      | .active_train.landed_at = $now
      | .landed_trains += [.active_train]
    ' <<<"$state_json")
  fi

  new_epoch=$(jq -r '.epoch' <<<"$new_state")
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): mark-landed train ${train_slug} epoch=${new_epoch}" >/dev/null

  if ((json_out)); then
    jq -n \
      --arg cid "$concert_id" \
      --arg slug "$train_slug" \
      --argjson epoch "$new_epoch" \
      --arg landed_at "$now" \
      '{event: "mark-landed", concert_id: $cid, train: $slug, landed_at: $landed_at, epoch: $epoch}'
  else
    printf 'Marked train %s landed in concert %s (epoch %s)\n' "$train_slug" "$concert_id" "$new_epoch"
  fi
}

cmd_eject() {
  local concert_id="" train_raw="" issue_raw="" merge_sha="" reason="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --train) require_value "$1" "$#"; train_raw=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --merge-sha) require_value "$1" "$#"; merge_sha=$2; shift 2 ;;
      --reason) require_value "$1" "$#"; reason=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony eject --concert <id> --train <slug> --issue <owner/repo#N|N> --merge-sha <sha> --reason <text> [--json]\n'
        return 0
        ;;
      *) die_usage "eject: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "eject: --concert is required"
  [[ -n $train_raw ]] || die_usage "eject: --train is required"
  [[ -n $issue_raw ]] || die_usage "eject: --issue is required"
  [[ -n $merge_sha ]] || die_usage "eject: --merge-sha is required"
  [[ -n $reason ]] || die_usage "eject: --reason is required"
  validate_concert_id "$concert_id"
  extract_issue_num "$issue_raw" >/dev/null

  local train_slug
  train_slug=$(normalize_train_slug "$concert_id" "$train_raw")

  symphony_with_lock "eject ${concert_id} ${issue_raw} from ${train_slug}" \
    .git/ \
    "symphony/claims/" \
    "symphony/concerts/${concert_id}/state" \
    "symphony/concerts/${concert_id}/discoveries" \
    -- eject "$concert_id" "$train_slug" "$issue_raw" "$merge_sha" "$reason" "$json_out"
}

locked_eject() {
  local concert_id=$1 train_slug=$2 issue_raw=$3 merge_sha=$4 reason=$5 json_out=$6

  local state_ref dag_ref disc_ref state_oid disc_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")
  disc_oid=$(ref_oid "$disc_ref")

  local state_json dag_container disc_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")
  disc_json=$(ref_read_json_or_die "$disc_ref" "discoveries ref missing for concert '${concert_id}'")

  local remote all_claims
  remote=$(jq -r '.remote // empty' <<<"$state_json")
  all_claims=$(list_all_claims_json "$remote")

  local canonical_issue issue_num
  canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")
  issue_num=$(extract_issue_num "$canonical_issue")

  local train_wt train_branch
  train_wt=$(jq -r --arg s "$train_slug" '
    ([.active_train] + .in_flight_trains) | map(select(.slug == $s)) | .[0].worktree // empty
  ' <<<"$state_json")
  train_branch=$(jq -r --arg s "$train_slug" '
    ([.active_train] + .in_flight_trains) | map(select(.slug == $s)) | .[0].branch // empty
  ' <<<"$state_json")

  [[ -n $train_wt && -d $train_wt ]] || die "eject: worktree for train '${train_slug}' not found (run resume first)" 1

  local dirty
  dirty=$(git -C "$train_wt" status --porcelain)
  [[ -z $dirty ]] || die "eject: train worktree ${train_wt} is not clean" 1

  local full_merge_sha
  if ! full_merge_sha=$(git -C "$train_wt" rev-parse --verify "${merge_sha}^{commit}" 2>/dev/null); then
    die "eject: invalid merge commit: ${merge_sha}" 1
  fi
  if ! git -C "$train_wt" rev-parse --verify "${full_merge_sha}^2" >/dev/null 2>&1; then
    die "eject: ${merge_sha} is not a merge commit (missing second parent for -m 1)" 1
  fi
  if ! git -C "$train_wt" merge-base --is-ancestor "$full_merge_sha" HEAD; then
    die "eject: ${merge_sha} is not an ancestor of train ${train_branch}" 1
  fi

  local norm_canonical
  norm_canonical=$(normalize_issue_key "$canonical_issue")

  # Validate that (concert, train, canonical issue, merge commit) identify exactly one current boarding
  # BEFORE mutating the train worktree or writing any state/discovery refs.
  local train_entries_json issue_entries_json issue_entry_count
  train_entries_json=$(jq -c --arg s "$train_slug" '.train_issues[$s] // []' <<<"$state_json")
  issue_entries_json=$(jq -c --arg norm "$norm_canonical" '
    def norm_id($x):
      ($x | tostring) as $s
      | if ($s | contains("#")) then ($s | split("#")) as $p | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else ($s | ascii_downcase) end;
    [.[] | select(norm_id(.issue) == $norm)]
  ' <<<"$train_entries_json")
  issue_entry_count=$(jq 'length' <<<"$issue_entries_json")

  if ((issue_entry_count == 0)); then
    local other_trains=""
    other_trains=$(jq -r --arg s "$train_slug" --arg norm "$norm_canonical" '
      def norm_id($x):
        ($x | tostring) as $s
        | if ($s | contains("#")) then ($s | split("#")) as $p | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
          else ($s | ascii_downcase) end;
      (.train_issues // {})
      | to_entries
      | map(select(.key != $s and ((.value // []) | any(norm_id(.issue) == $norm))) | .key)
      | join(", ")
    ' <<<"$state_json")
    if [[ -n $other_trains ]]; then
      die "eject: issue '${canonical_issue}' has no current boarding record on train '${train_slug}' in concert '${concert_id}' (found on train: ${other_trains})" 1
    fi
    die "eject: issue '${canonical_issue}' has no current boarding record on train '${train_slug}' in concert '${concert_id}'" 1
  fi
  if ((issue_entry_count > 1)); then
    die "eject: ambiguous boarding records (${issue_entry_count} entries) for '${canonical_issue}' on train '${train_slug}' in concert '${concert_id}'" 1
  fi

  local recorded_sha recorded_full_sha
  recorded_sha=$(jq -r '.[0].merge_sha // empty' <<<"$issue_entries_json")
  if [[ -z $recorded_sha ]]; then
    die "eject: boarding record for '${canonical_issue}' on train '${train_slug}' has no recorded merge_sha (for example, an adopted entry) and cannot be verified" 1
  fi
  if ! recorded_full_sha=$(git -C "$train_wt" rev-parse --verify "${recorded_sha}^{commit}" 2>/dev/null); then
    die "eject: recorded merge_sha '${recorded_sha}' for '${canonical_issue}' on train '${train_slug}' cannot be resolved to a commit" 1
  fi
  if [[ $recorded_full_sha != "$full_merge_sha" ]]; then
    local owner_issues=""
    owner_issues=$(jq -r --arg sha "$full_merge_sha" '
      [.[] | select((.merge_sha // "") == $sha) | .issue] | join(", ")
    ' <<<"$train_entries_json")
    if [[ -n $owner_issues ]]; then
      die "eject: merge commit ${full_merge_sha:0:10} belongs to ${owner_issues} on train '${train_slug}', not '${canonical_issue}' (expected ${recorded_full_sha:0:10})" 1
    fi
    die "eject: merge commit ${full_merge_sha:0:10} does not match current boarding of '${canonical_issue}' on train '${train_slug}' (expected ${recorded_full_sha:0:10})" 1
  fi

  # Verify the merge commit maps to exactly one entry on this train (reject ambiguous shared SHAs).
  local entry_sha="" entry_full_sha="" sha_match_count=0 all_train_shas=""
  all_train_shas=$(jq -r '.[] | .merge_sha // empty' <<<"$train_entries_json")
  while IFS= read -r entry_sha; do
    [[ -n $entry_sha ]] || continue
    if entry_full_sha=$(git -C "$train_wt" rev-parse --verify "${entry_sha}^{commit}" 2>/dev/null); then
      if [[ $entry_full_sha == "$full_merge_sha" ]]; then
        sha_match_count=$((sha_match_count + 1))
      fi
    fi
  done <<<"$all_train_shas"
  if ((sha_match_count != 1)); then
    die "eject: ambiguous merge commit ${full_merge_sha:0:10} matches ${sha_match_count} boarding entries on train '${train_slug}'" 1
  fi

  if ! git -C "$train_wt" revert --no-edit -m 1 "$full_merge_sha" >/dev/null 2>&1; then
    git -C "$train_wt" revert --abort >/dev/null 2>&1 || true
    die "eject: revert of ${merge_sha} conflicted on ${train_branch}; aborted cleanly" 1
  fi

  local revert_sha now
  revert_sha=$(git -C "$train_wt" rev-parse HEAD)
  now=$(symphony_now_iso)

  local self_claims foreign_claims impact_json foreign_impact_json
  self_claims=$(jq -c --arg cid "$concert_id" '[.[] | select(.concert_id == $cid)]' <<<"$all_claims")
  foreign_claims=$(jq -c --arg cid "$concert_id" '[.[] | select(.concert_id != $cid)]' <<<"$all_claims")
  impact_json=$(compute_impacted_downstream_json "$dag_container" "$state_json" "$self_claims" "$canonical_issue")
  foreign_impact_json=$(compute_impacted_downstream_json "$dag_container" "$state_json" "$foreign_claims" "$canonical_issue")
  local impacted_foreign_claimed
  impacted_foreign_claimed=$(jq -c '.impacted_claimed' <<<"$foreign_impact_json")

  local seq ticket_id
  seq=$(jq -r '.next_seq // 1' <<<"$disc_json")
  printf -v ticket_id 'D-%03d' "$seq"

  local orig_branch
  orig_branch=$(jq -r '.[0].branch // empty' <<<"$issue_entries_json")

  local ticket_json new_disc new_state new_epoch
  ticket_json=$(jq -n \
    --arg id "$ticket_id" \
    --arg issue "$canonical_issue" \
    --argjson num "$issue_num" \
    --arg reason "ejected from ${train_branch} (${full_merge_sha:0:10} -> revert ${revert_sha:0:10}): ${reason}" \
    --arg branch "$orig_branch" \
    --arg now "$now" \
    --argjson impact "$impact_json" \
    --argjson foreign_claimed "$impacted_foreign_claimed" \
    '{
      id: $id,
      issue: $issue,
      issue_num: $num,
      kind: "failed",
      reason: $reason,
      evidence: null,
      branch: (if ($branch | length) > 0 then $branch else null end),
      impacted_downstream: $impact.impacted,
      impacted_merged: $impact.impacted_merged,
      impacted_claimed: $impact.impacted_claimed,
      impacted_foreign_claimed: $foreign_claimed,
      status: "open",
      created_at: $now,
      resolved_at: null,
      resolution: null
    }')

  new_disc=$(jq --argjson t "$ticket_json" '.next_seq = ((.next_seq // 1) + 1) | .tickets += [$t]' <<<"$disc_json")

  # Record durable ejection_holds for all impacted merged and this concert's claimed descendants
  # (foreign-concert claims are reported separately under impacted_foreign_claimed and not falsely
  # marked as enforced by this concert).
  new_state=$(jq \
    --arg id "$canonical_issue" \
    --arg norm "$norm_canonical" \
    --argjson num "$issue_num" \
    --arg slug "$train_slug" \
    --arg msha "$full_merge_sha" \
    --arg rsha "$revert_sha" \
    --arg reason "$reason" \
    --arg branch "$orig_branch" \
    --arg tid "$ticket_id" \
    --arg now "$now" \
    --argjson impact "$impact_json" \
    --argjson foreign_claimed "$impacted_foreign_claimed" \
    '
    def norm_id($x):
      ($x | tostring) as $s
      | if ($s | contains("#")) then ($s | split("#")) as $p | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else ($s | ascii_downcase) end;
    .epoch += 1
    | .updated_at = $now
    | .merged_tasks = [.merged_tasks[] | select(norm_id(.) != $norm)]
    | .train_issues[$slug] = [(.train_issues[$slug] // [])[] | select(norm_id(.issue) != $norm)]
    | .ejection_holds = (
        (.ejection_holds // {})
        | to_entries
        | map(select(norm_id(.key) != $norm))
        | from_entries
        | reduce ($impact.impacted_merged[]) as $d (.;
            .[$d] = {
              issue: $d,
              status: "merged",
              ejected_prerequisites: (((.[$d].ejected_prerequisites // []) + [$id]) | unique),
              reason: "prerequisite \($id) was ejected (ticket \($tid)): \($reason)",
              ticket_id: $tid,
              held_at: $now
            }
          )
        | reduce ($impact.impacted_claimed[]) as $d (.;
            .[$d] = {
              issue: $d,
              status: "claimed",
              ejected_prerequisites: (((.[$d].ejected_prerequisites // []) + [$id]) | unique),
              reason: "prerequisite \($id) was ejected (ticket \($tid)): \($reason)",
              ticket_id: $tid,
              held_at: $now
            }
          )
      )
    | .parked_tasks[$id] = {
        issue: $id,
        issue_num: $num,
        kind: "failed",
        reason: $reason,
        branch: (if ($branch | length) > 0 then $branch else null end),
        worktree: null,
        ticket_id: $tid,
        parked_at: $now
      }
    | .ejected_tasks += [{
        issue: $id,
        train: $slug,
        merge_sha: $msha,
        revert_sha: $rsha,
        reason: $reason,
        ejected_at: $now,
        impacted_downstream: $impact.impacted,
        impacted_merged: $impact.impacted_merged,
        impacted_claimed: $impact.impacted_claimed,
        impacted_foreign_claimed: $foreign_claimed
      }]
    ' <<<"$state_json")

  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_write_json_cas "$disc_ref" "$new_disc" "$disc_oid" "symphony(${concert_id}): eject discovery ${ticket_id} for ${canonical_issue}" >/dev/null
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): eject ${canonical_issue} from ${train_slug} epoch=${new_epoch}" >/dev/null

  local holds_json result_json
  holds_json=$(jq -c '.ejection_holds // {}' <<<"$new_state")
  result_json=$(jq -n \
    --arg cid "$concert_id" \
    --arg train "$train_slug" \
    --arg branch "$train_branch" \
    --arg issue "$canonical_issue" \
    --arg msha "$full_merge_sha" \
    --arg rsha "$revert_sha" \
    --arg tid "$ticket_id" \
    --argjson epoch "$new_epoch" \
    --argjson impact "$impact_json" \
    --argjson foreign_claimed "$impacted_foreign_claimed" \
    --argjson holds "$holds_json" \
    '{
      event: "eject",
      concert_id: $cid,
      train: $train,
      train_branch: $branch,
      issue: $issue,
      merge_sha: $msha,
      revert_sha: $rsha,
      ticket_id: $tid,
      epoch: $epoch,
      impacted_downstream: $impact.impacted,
      impacted_merged: $impact.impacted_merged,
      impacted_claimed: $impact.impacted_claimed,
      impacted_foreign_claimed: $foreign_claimed,
      ejection_holds: $holds
    }')

  if ((json_out)); then
    printf '%s\n' "$result_json"
  else
    jq -r '
      "Ejected \(.issue) from \(.train_branch) (revert \(.revert_sha[0:10]), ticket \(.ticket_id), epoch \(.epoch))",
      "  impacted_merged:  \(.impacted_merged | join(", ") | if . == "" then "none" else . end)",
      "  impacted_claimed: \(.impacted_claimed | join(", ") | if . == "" then "none" else . end)",
      "  ejection_holds:   \(.ejection_holds | keys | join(", ") | if . == "" then "none" else . end)"
    ' <<<"$result_json"
  fi
}

cmd_reconcile() {
  local concert_id="" issue_raw="" reason="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --reason) require_value "$1" "$#"; reason=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony reconcile --concert <id> --issue <owner/repo#N|N> [--reason <text>] [--json]\n'
        return 0
        ;;
      *) die_usage "reconcile: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "reconcile: --concert is required"
  [[ -n $issue_raw ]] || die_usage "reconcile: --issue is required"
  validate_concert_id "$concert_id"
  extract_issue_num "$issue_raw" >/dev/null

  symphony_with_lock "reconcile ${concert_id} ${issue_raw}" \
    "symphony/concerts/${concert_id}/state" \
    -- reconcile "$concert_id" "$issue_raw" "$reason" "$json_out"
}

locked_reconcile() {
  local concert_id=$1 issue_raw=$2 reason=$3 json_out=$4

  local state_ref dag_ref state_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")

  local state_json dag_container
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")

  local remote all_claims other_merged
  remote=$(jq -r '.remote // empty' <<<"$state_json")
  all_claims=$(list_all_claims_json "$remote")
  other_merged=$(list_other_concerts_merged_json "$concert_id")

  local canonical_issue norm_canonical
  canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")
  norm_canonical=$(normalize_issue_key "$canonical_issue")

  if ! jq -e --arg norm "$norm_canonical" '
    def norm_id($x):
      ($x | tostring) as $s
      | if ($s | contains("#")) then ($s | split("#")) as $p | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else ($s | ascii_downcase) end;
    (.ejection_holds // {}) | keys | any(norm_id(.) == $norm)
  ' >/dev/null <<<"$state_json"; then
    die "reconcile: issue '${canonical_issue}' does not have an active ejection hold in concert '${concert_id}'" 1
  fi

  # Verify every prerequisite is now transitively satisfied and hold-free before clearing this hold.
  local prereq_check prereq_ok
  prereq_check=$(check_prereqs_satisfied_json "$dag_container" "$state_json" "$canonical_issue")
  prereq_ok=$(jq -r '.ok' <<<"$prereq_check")
  if [[ $prereq_ok != "true" ]]; then
    local unsat_csv
    unsat_csv=$(jq -r '.unsatisfied | join(", ")' <<<"$prereq_check")
    die "reconcile refused for '${canonical_issue}': prerequisite(s) still unsatisfied or held: ${unsat_csv}" 1
  fi

  local frontier_before
  frontier_before=$(compute_frontier_json "$dag_container" "$state_json" "$all_claims" "$other_merged")

  local now new_state new_epoch
  now=$(symphony_now_iso)
  new_state=$(jq \
    --arg id "$canonical_issue" \
    --arg norm "$norm_canonical" \
    --arg reason "$reason" \
    --arg now "$now" \
    '
    def norm_id($x):
      ($x | tostring) as $s
      | if ($s | contains("#")) then ($s | split("#")) as $p | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else ($s | ascii_downcase) end;
    .epoch += 1
    | .updated_at = $now
    | .ejection_holds = (
        (.ejection_holds // {})
        | to_entries
        | map(select(norm_id(.key) != $norm))
        | from_entries
      )
    | .reconciled_tasks = ((.reconciled_tasks // []) + [{
        issue: $id,
        reason: (if ($reason | length) > 0 then $reason else null end),
        reconciled_at: $now
      }])
    ' <<<"$state_json")
  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): reconcile ${canonical_issue} epoch=${new_epoch}" >/dev/null

  local frontier_after
  frontier_after=$(compute_frontier_json "$dag_container" "$new_state" "$all_claims" "$other_merged")

  local holds_json result_json
  holds_json=$(jq -c '.ejection_holds // {}' <<<"$new_state")
  result_json=$(jq -n \
    --arg cid "$concert_id" \
    --arg issue "$canonical_issue" \
    --arg reason "$reason" \
    --argjson epoch "$new_epoch" \
    --argjson before "$frontier_before" \
    --argjson after "$frontier_after" \
    --argjson holds "$holds_json" \
    '
    ($before | map(.id)) as $before_ids
    | [$after[] | select(.id as $x | ($before_ids | index($x)) == null)] as $unlocked
    | {
        event: "reconcile",
        concert_id: $cid,
        issue: $issue,
        reason: (if ($reason | length) > 0 then $reason else null end),
        epoch: $epoch,
        newly_unlocked: $unlocked,
        frontier_remaining: ($after | length),
        remaining_ejection_holds: ($holds | keys)
      }
    ')

  if ((json_out)); then
    printf '%s\n' "$result_json"
  else
    jq -r '
      "Reconciled \(.issue) in concert \(.concert_id) (epoch \(.epoch))",
      "  newly_unlocked:           \(.newly_unlocked | map(.id) | join(", ") | if . == "" then "none" else . end)",
      "  remaining_ejection_holds: \(.remaining_ejection_holds | join(", ") | if . == "" then "none" else . end)"
    ' <<<"$result_json"
  fi
}

cmd_discoveries() {
  local concert_id="" status_filter="all" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --status) require_value "$1" "$#"; status_filter=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony discoveries --concert <id> [--status all|open|resolved] [--json]\n'
        return 0
        ;;
      *) die_usage "discoveries: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "discoveries: --concert is required"
  validate_concert_id "$concert_id"
  case "$status_filter" in
    all | open | resolved) ;;
    *) die_usage "discoveries: invalid --status: ${status_filter}" ;;
  esac

  local disc_ref disc_json
  disc_ref=$(concert_discoveries_ref "$concert_id")
  disc_json=$(ref_read_json_or_die "$disc_ref" "concert '${concert_id}' not found")

  local filtered
  filtered=$(jq --arg sf "$status_filter" '
    if $sf == "all" then .tickets
    else [.tickets[] | select(.status == $sf)]
    end
  ' <<<"$disc_json")

  if ((json_out)); then
    printf '%s\n' "$filtered"
  else
    local count
    count=$(jq 'length' <<<"$filtered")
    if ((count == 0)); then
      printf 'No discoveries (%s) for concert %s\n' "$status_filter" "$concert_id"
      return 0
    fi
    jq -r '.[] | "\(.id) [\(.status)] (\(.kind)) \(.issue // "-"): \(.reason)"' <<<"$filtered"
  fi
}

cmd_discovery_add() {
  local concert_id="" issue_raw="" kind="" reason="" evidence_file="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --issue) require_value "$1" "$#"; issue_raw=$2; shift 2 ;;
      --kind) require_value "$1" "$#"; kind=$2; shift 2 ;;
      --reason) require_value "$1" "$#"; reason=$2; shift 2 ;;
      --evidence) require_value "$1" "$#"; evidence_file=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony discovery-add --concert <id> --kind <failed|missing-edge|new-task|blocked> --reason <text> [--issue <owner/repo#N|N>] [--evidence <file>] [--json]\n'
        return 0
        ;;
      *) die_usage "discovery-add: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "discovery-add: --concert is required"
  [[ -n $kind ]] || die_usage "discovery-add: --kind is required"
  [[ -n $reason ]] || die_usage "discovery-add: --reason is required"
  validate_concert_id "$concert_id"
  validate_discovery_kind "$kind"
  if [[ -n $issue_raw ]]; then
    extract_issue_num "$issue_raw" >/dev/null
  fi
  if [[ -n $evidence_file && ! -r $evidence_file ]]; then
    die_usage "discovery-add: evidence file not readable: ${evidence_file}"
  fi

  symphony_with_lock "discovery-add concert ${concert_id}" \
    "symphony/concerts/${concert_id}/discoveries" \
    "symphony/concerts/${concert_id}/state" \
    -- discovery-add "$concert_id" "$issue_raw" "$kind" "$reason" "$evidence_file" "$json_out"
}

locked_discovery_add() {
  local concert_id=$1 issue_raw=$2 kind=$3 reason=$4 evidence_file=$5 json_out=$6

  local state_ref dag_ref disc_ref state_oid disc_oid
  state_ref=$(concert_state_ref "$concert_id")
  dag_ref=$(concert_dag_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")
  disc_oid=$(ref_oid "$disc_ref")

  local state_json dag_container disc_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  dag_container=$(ref_read_json_or_die "$dag_ref" "dag ref missing for concert '${concert_id}'")
  disc_json=$(ref_read_json_or_die "$disc_ref" "discoveries ref missing for concert '${concert_id}'")

  local canonical_issue="" issue_num_json="null"
  if [[ -n $issue_raw ]]; then
    local all_claims
    all_claims=$(list_all_claims_json "")
    canonical_issue=$(resolve_issue_selector_or_die "$dag_container" "$state_json" "$all_claims" "$issue_raw")
    issue_num_json=$(extract_issue_num "$canonical_issue")
  fi

  local evidence_text=""
  if [[ -n $evidence_file ]]; then
    evidence_text=$(head -c 16384 -- "$evidence_file")
  fi

  local now seq ticket_id
  now=$(symphony_now_iso)
  seq=$(jq -r '.next_seq // 1' <<<"$disc_json")
  printf -v ticket_id 'D-%03d' "$seq"

  local ticket_json new_disc new_state new_epoch
  ticket_json=$(jq -n \
    --arg id "$ticket_id" \
    --arg issue "$canonical_issue" \
    --argjson num "$issue_num_json" \
    --arg kind "$kind" \
    --arg reason "$reason" \
    --arg evidence "$evidence_text" \
    --arg now "$now" \
    '{
      id: $id,
      issue: (if ($issue | length) > 0 then $issue else null end),
      issue_num: $num,
      kind: $kind,
      reason: $reason,
      evidence: (if ($evidence | length) > 0 then $evidence else null end),
      branch: null,
      status: "open",
      created_at: $now,
      resolved_at: null,
      resolution: null
    }')

  new_disc=$(jq --argjson t "$ticket_json" '.next_seq = ((.next_seq // 1) + 1) | .tickets += [$t]' <<<"$disc_json")
  new_state=$(jq --arg now "$now" '.epoch += 1 | .updated_at = $now' <<<"$state_json")
  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_write_json_cas "$disc_ref" "$new_disc" "$disc_oid" "symphony(${concert_id}): discovery ${ticket_id}" >/dev/null
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): discovery ${ticket_id} epoch=${new_epoch}" >/dev/null

  if ((json_out)); then
    jq -n --arg cid "$concert_id" --argjson epoch "$new_epoch" --argjson ticket "$ticket_json" \
      '{event: "discovery-add", concert_id: $cid, epoch: $epoch, ticket: $ticket}'
  else
    printf 'Added discovery %s (%s) to concert %s (epoch %s)\n' "$ticket_id" "$kind" "$concert_id" "$new_epoch"
  fi
}

cmd_discovery_resolve() {
  local concert_id="" ticket_id="" resolution="" json_out=0
  while (($#)); do
    case "$1" in
      --concert) require_value "$1" "$#"; concert_id=$2; shift 2 ;;
      --id) require_value "$1" "$#"; ticket_id=$2; shift 2 ;;
      --resolution) require_value "$1" "$#"; resolution=$2; shift 2 ;;
      --json) json_out=1; shift ;;
      --help | -h)
        printf 'usage: git symphony discovery-resolve --concert <id> --id <ticket_id> --resolution <text> [--json]\n'
        return 0
        ;;
      *) die_usage "discovery-resolve: unknown option: $1" ;;
    esac
  done
  [[ -n $concert_id ]] || die_usage "discovery-resolve: --concert is required"
  [[ -n $ticket_id ]] || die_usage "discovery-resolve: --id is required"
  [[ -n $resolution ]] || die_usage "discovery-resolve: --resolution is required"
  validate_concert_id "$concert_id"

  symphony_with_lock "discovery-resolve ${concert_id}/${ticket_id}" \
    "symphony/concerts/${concert_id}/discoveries" \
    "symphony/concerts/${concert_id}/state" \
    -- discovery-resolve "$concert_id" "$ticket_id" "$resolution" "$json_out"
}

locked_discovery_resolve() {
  local concert_id=$1 ticket_id=$2 resolution=$3 json_out=$4

  local state_ref disc_ref state_oid disc_oid
  state_ref=$(concert_state_ref "$concert_id")
  disc_ref=$(concert_discoveries_ref "$concert_id")
  state_oid=$(ref_oid "$state_ref")
  disc_oid=$(ref_oid "$disc_ref")

  local state_json disc_json
  state_json=$(ref_read_json_or_die "$state_ref" "concert '${concert_id}' not found")
  disc_json=$(ref_read_json_or_die "$disc_ref" "discoveries ref missing for concert '${concert_id}'")

  if ! jq -e --arg id "$ticket_id" '.tickets | any(.id == $id)' >/dev/null <<<"$disc_json"; then
    die "discovery-resolve: ticket '${ticket_id}' not found in concert '${concert_id}'" 1
  fi

  local now new_disc new_state new_epoch resolved_ticket
  now=$(symphony_now_iso)
  new_disc=$(jq --arg id "$ticket_id" --arg res "$resolution" --arg now "$now" '
    .tickets |= map(if .id == $id then .status = "resolved" | .resolution = $res | .resolved_at = $now else . end)
  ' <<<"$disc_json")
  resolved_ticket=$(jq --arg id "$ticket_id" '.tickets[] | select(.id == $id)' <<<"$new_disc")

  new_state=$(jq --arg now "$now" '.epoch += 1 | .updated_at = $now' <<<"$state_json")
  new_epoch=$(jq -r '.epoch' <<<"$new_state")

  ref_write_json_cas "$disc_ref" "$new_disc" "$disc_oid" "symphony(${concert_id}): resolve discovery ${ticket_id}" >/dev/null
  ref_write_json_cas "$state_ref" "$new_state" "$state_oid" "symphony(${concert_id}): resolve discovery ${ticket_id} epoch=${new_epoch}" >/dev/null

  if ((json_out)); then
    jq -n --arg cid "$concert_id" --argjson epoch "$new_epoch" --argjson ticket "$resolved_ticket" \
      '{event: "discovery-resolve", concert_id: $cid, epoch: $epoch, ticket: $ticket}'
  else
    printf 'Resolved discovery %s in concert %s (epoch %s)\n' "$ticket_id" "$concert_id" "$new_epoch"
  fi
}
