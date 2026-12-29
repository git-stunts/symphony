# shellcheck shell=bash
# Taskalisk DAG & plan admission loading, execution scope validation,
# transitive rolling-frontier computation, holds/meters admission, and downstream impact analysis.

validate_dag_json() {
  local raw_json=$1
  if ! jq -e '
    type == "object"
    and (.nodes | type == "array")
    and (.nodes | all(type == "object" and (.id | type == "string") and (.id | length > 0)))
    and (.edges | type == "object")
    and (((.edges.declared | type == "array") or (.edges.reduced | type == "array")))
  ' >/dev/null 2>&1 <<<"$raw_json"; then
    die "invalid Taskalisk dag.json: expected object with .nodes array (non-empty .id) and .edges.{declared|reduced} array" 2
  fi
}

load_dag_from_file() {
  local dag_file=$1
  if [[ ! -f $dag_file || ! -r $dag_file ]]; then
    die "cannot read dag file: ${dag_file}" 2
  fi
  local raw_json
  raw_json=$(cat -- "$dag_file")
  validate_dag_json "$raw_json"
  printf '%s\n' "$raw_json"
}

load_plan_file() {
  local plan_file=$1
  if [[ ! -f $plan_file || ! -r $plan_file ]]; then
    die "cannot read plan file: ${plan_file}" 2
  fi
  cat -- "$plan_file"
}

# Enforces single-repository execution scope at init and refresh-dag.
# External prerequisites from other repositories remain valid graph inputs,
# while multi-repo DAGs with no declared execution repository fail closed.
resolve_execution_repo_or_die() {
  local dag_json=$1
  local explicit_repo=${2:-}
  local existing_repo=${3:-}

  if [[ -n $explicit_repo ]]; then
    validate_repo_slug "$explicit_repo"
  fi

  local dag_source_repo
  dag_source_repo=$(jq -r '.source.repository // empty' <<<"$dag_json")
  if [[ -n $dag_source_repo ]]; then
    validate_repo_slug "$dag_source_repo"
  fi

  if [[ -n $explicit_repo && -n $dag_source_repo ]]; then
    if [[ ${explicit_repo,,} != "${dag_source_repo,,}" ]]; then
      die "execution scope mismatch: --repo '${explicit_repo}' conflicts with dag.source.repository '${dag_source_repo}'" 2
    fi
  fi

  local chosen=""
  if [[ -n $explicit_repo ]]; then
    chosen=$explicit_repo
  elif [[ -n $dag_source_repo ]]; then
    chosen=$dag_source_repo
  elif [[ -n $existing_repo ]]; then
    chosen=$existing_repo
  else
    local repos_json repo_count
    repos_json=$(jq -c '
      [.nodes[]?.id | tostring | select(contains("#")) | split("#")[0]]
      | reduce .[] as $r ({}; if .[($r | ascii_downcase)] == null then .[($r | ascii_downcase)] = $r else . end)
      | [.[]] | sort
    ' <<<"$dag_json")
    repo_count=$(jq 'length' <<<"$repos_json")
    if ((repo_count > 1)); then
      local repo_csv
      repo_csv=$(jq -r 'join(", ")' <<<"$repos_json")
      die "ambiguous execution scope: DAG contains issues from multiple repositories (${repo_csv}) with no source.repository; pass --repo <owner/repo> or set dag.source.repository" 2
    elif ((repo_count == 1)); then
      chosen=$(jq -r '.[0]' <<<"$repos_json")
    fi
  fi

  if [[ -n $existing_repo && -n $chosen ]]; then
    if [[ ${existing_repo,,} != "${chosen,,}" ]]; then
      die "refresh-dag refused: DAG execution repository '${chosen}' does not match concert execution repository '${existing_repo}'" 1
    fi
    chosen=$existing_repo
  fi

  printf '%s\n' "$chosen"
}

# Extracts Taskalisk admission metadata (holds, meters, status, dispatch holds)
# from a Taskalisk plan NDJSON stream or Parley receipt (.jsonl).
extract_plan_admission_json() {
  local plan_ndjson=$1
  local dag_json=$2
  local sem_caps_json=$3
  local execution_repo=${4:-}

  local parsed
  if ! parsed=$(jq -s \
    --argjson dag "$dag_json" \
    --argjson sem_caps "$sem_caps_json" \
    --arg exec_repo "$execution_repo" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    def repo_of($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then ($s | split("#")[0] | ascii_downcase) else "" end;
    def norm_meters($ms):
      [($ms // [])[] |
        if type == "object" then
          {name: (.name | tostring), slots: ((.slots // 1) | tonumber)}
        elif type == "string" then
          if contains("*") then
            (split("*")) as $p | {name: $p[0], slots: ($p[1] | tonumber)}
          else
            {name: ., slots: 1}
          end
        else empty
        end
      ]
      | reduce .[] as $m ({}; .[$m.name] = ((.[$m.name] // 0) + $m.slots))
      | to_entries | map({name: .key, slots: .value}) | sort_by(.name);
    def is_static_batch_hold($reason):
      ($reason | ascii_downcase) as $r
      | (($r | test("blocked|lifecycle|withhold|deferred|dispatch_hold|dispatch hold"))
         and (($r | test("holds conflict|hold conflict|semaphore|meter|conflicts with")) | not));

    (map(select((._schema.id // "") == "taskalisk.plan")) | .[0]) as $plan
    | if $plan == null then
        {error: "plan stream is missing a taskalisk.plan record"}
      elif ($plan.ok != true) then
        {error: "taskalisk.plan is not ok (ok=\($plan.ok), errors=\(($plan.error_codes // []) | join(",")))"}
      elif (($dag.artifact_hash // "") == "" or ($plan.artifact_hash // "") == "") then
        {error: "both dag.json and plan stream must provide a non-empty artifact_hash for admission parity"}
      elif ($dag.artifact_hash != $plan.artifact_hash) then
        {error: "plan artifact_hash (\($plan.artifact_hash)) does not match dag.json artifact_hash (\($dag.artifact_hash))"}
      else
        (map(select((._schema.id // "") == "taskalisk.frontier_node" or (._schema.id // "") == "taskalisk.node"))) as $pnodes
        | (map(select((._schema.id // "") == "taskalisk.lifecycle_finding" and (.withhold_dispatch == true)))) as $lholds
        | (map(select((._schema.id // "") == "taskalisk.batch")) | .[0]) as $batch
        | (reduce $pnodes[] as $n ({};
            (norm_id($n.id)) as $k
            | .[$k] = {
                id: $n.id,
                status: ($n.status // "open"),
                holds: ($n.holds // []),
                meters: norm_meters($n.meters // []),
                dispatch_holds: (if ($n.status // "") == "blocked" then ["status_blocked"] else [] end)
              }
          )) as $nodes_base
        | (reduce $lholds[] as $lf ($nodes_base;
            (norm_id($lf.subject)) as $k
            | ("lifecycle:\($lf.rule // "unknown"):\($lf.classification // "hold")") as $tag
            | .[$k] = (
                (.[$k] // {id: $lf.subject, status: "open", holds: [], meters: [], dispatch_holds: []})
                | .dispatch_holds = ((.dispatch_holds + [$tag]) | unique)
              )
          )) as $nodes_with_lc
        | (reduce (($batch.skipped // [])[]) as $sk ($nodes_with_lc;
            if is_static_batch_hold($sk.reason // "") then
              (norm_id($sk.id)) as $k
              | .[$k] = (
                  (.[$k] // {id: $sk.id, status: "open", holds: [], meters: [], dispatch_holds: []})
                  | .dispatch_holds = ((.dispatch_holds + ["batch_hold:\($sk.reason)"]) | unique)
                )
            else .
            end
          )) as $nodes_final
        | ($exec_repo | ascii_downcase) as $er
        | ([($dag.nodes // [])[]
            | select((.state // "") != "done")
            | select((.opaque // false) == false)
            | select((.untrusted // false) == false)
            | select($er == "" or repo_of(.id) == "" or repo_of(.id) == $er)
            | .id
            | select($nodes_final[norm_id(.)] == null)
          ]) as $missing
        | if ($missing | length) > 0 then
            {error: "plan stream is missing admission metadata for open executable node(s): \($missing | join(", "))"}
          else
            {
              error: null,
              admission: {
                complete: true,
                source: "taskalisk-plan",
                artifact_hash: ($plan.artifact_hash // $dag.artifact_hash // null),
                sem_capacities: ((reduce (($batch.semaphores_with_unknown_capacity_treated_as_1 // [])[]) as $u ({}; .[$u] = 1)) + $sem_caps),
                unknown_semaphores: ($batch.semaphores_with_unknown_capacity_treated_as_1 // []),
                nodes: $nodes_final
              }
            }
          end
      end
    ' <<<"$plan_ndjson" 2>&1); then
    die "failed to parse Taskalisk plan NDJSON: ${parsed}" 2
  fi

  local err_msg
  err_msg=$(jq -r '.error // empty' <<<"$parsed")
  if [[ -n $err_msg ]]; then
    die "invalid Taskalisk plan admission evidence: ${err_msg}" 1
  fi
  jq -c '.admission' <<<"$parsed"
}

# Builds admission metadata when only a saved dag.json is provided (no --plan-file).
# A bare taskalisk.dag omits holds, meters, and lifecycle dispatch holds, so unless
# inline declarations exist or --allow-unadmitted-dag is passed, admission is marked
# incomplete and claim-next refuses cleanly before creating any claim or worktree.
build_admission_from_dag_only() {
  local dag_json=$1
  local sem_caps_json=$2
  local allow_unadmitted=${3:-0}

  jq -n \
    --argjson dag "$dag_json" \
    --argjson sem_caps "$sem_caps_json" \
    --argjson allow "$allow_unadmitted" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    def norm_meters($ms):
      [($ms // [])[] |
        if type == "object" then
          {name: (.name | tostring), slots: ((.slots // 1) | tonumber)}
        elif type == "string" then
          if contains("*") then
            (split("*")) as $p | {name: $p[0], slots: ($p[1] | tonumber)}
          else
            {name: ., slots: 1}
          end
        else empty
        end
      ]
      | reduce .[] as $m ({}; .[$m.name] = ((.[$m.name] // 0) + $m.slots))
      | to_entries | map({name: .key, slots: .value}) | sort_by(.name);
    def inline_holds_for($n):
      (if ($n.status // "") == "blocked" then ["status_blocked"] else [] end)
      + (if ($n.dispatch_hold // null) != null and ($n.dispatch_hold != false) then
           [(if ($n.dispatch_hold | type) == "string" then $n.dispatch_hold else "dispatch_hold" end)]
         else [] end)
      + (if ($n.dispatch_holds | type) == "array" then $n.dispatch_holds else [] end)
      | unique;
    ($dag.nodes // []) as $all_nodes
    | ([$all_nodes[] | select((.state // "") != "done" and (.opaque // false) == false and (.untrusted // false) == false)]) as $open_nodes
    | (reduce $all_nodes[] as $n ({};
        .[norm_id($n.id)] = {
          id: $n.id,
          status: ($n.status // "open"),
          holds: ($n.holds // []),
          meters: norm_meters($n.meters // []),
          dispatch_holds: inline_holds_for($n)
        }
      )) as $inline_map
    | if ($dag.admission | type) == "object" and ($dag.admission.complete == true) then
        $dag.admission
        | .sem_capacities = ((.sem_capacities // {}) + $sem_caps)
      elif ($open_nodes | length) == 0 then
        {
          complete: true,
          source: "empty-dag",
          sem_capacities: $sem_caps,
          nodes: $inline_map
        }
      elif ($open_nodes | all(has("holds") or has("meters") or has("dispatch_hold") or has("dispatch_holds"))) then
        {
          complete: true,
          source: "inline-dag",
          sem_capacities: $sem_caps,
          nodes: $inline_map
        }
      elif $allow == 1 then
        {
          complete: true,
          unadmitted_override: true,
          source: "unadmitted-override",
          sem_capacities: $sem_caps,
          nodes: $inline_map
        }
      else
        {
          complete: false,
          source: "dag-only",
          reason: "saved dag.json omits Taskalisk plan admission metadata (holds, meters, lifecycle dispatch holds); pass --plan-file <plan.jsonl|receipt.jsonl> or --allow-unadmitted-dag",
          sem_capacities: $sem_caps,
          nodes: $inline_map
        }
      end
    '
}

load_dag_from_taskalisk() {
  local roadmap=${1:-}
  local sem_caps_json=${2:-"{}"}
  local explicit_repo=${3:-}
  local existing_repo=${4:-}
  require_taskalisk

  local -a plan_cmd=(taskalisk plan --repo .)
  if [[ -n $roadmap ]]; then
    plan_cmd+=(--root "$roadmap")
  fi

  local cap_entries="" entry=""
  cap_entries=$(jq -r 'to_entries[] | "\(.key)=\(.value)"' <<<"$sem_caps_json")
  while IFS= read -r entry; do
    [[ -n $entry ]] || continue
    plan_cmd+=(--sem-capacity "$entry")
  done <<<"$cap_entries"

  local out
  if ! out=$("${plan_cmd[@]}"); then
    die "taskalisk plan failed; inspect stderr or pass --dag-file <path> --plan-file <path>" 1
  fi

  local ok_status
  ok_status=$(jq -r -s '
    (map(select(._schema.id == "taskalisk.plan")) | .[0]) as $p
    | if ($p == null) then "missing"
      elif ($p.ok == true) then "ok"
      else "not_ok"
      end
  ' <<<"$out")
  if [[ $ok_status != "ok" ]]; then
    die "taskalisk plan was not ok (status: ${ok_status}); refusing to load DAG" 1
  fi

  local graph_path receipt_path
  graph_path=$(jq -r -s 'map(select(._schema.id == "taskalisk.artifact" and .kind == "graph")) | .[0].path // empty' <<<"$out")
  receipt_path=$(jq -r -s 'map(select(._schema.id == "parley.run.bootstrap")) | .[0].paths.receipt // empty' <<<"$out")

  if [[ -z $graph_path || ! -f $graph_path ]]; then
    die "taskalisk plan did not produce a readable dag.json artifact" 1
  fi

  local raw_json exec_repo admission_json
  raw_json=$(load_dag_from_file "$graph_path")
  exec_repo=$(resolve_execution_repo_or_die "$raw_json" "$explicit_repo" "$existing_repo")
  admission_json=$(extract_plan_admission_json "$out" "$raw_json" "$sem_caps_json" "$exec_repo")

  jq -n \
    --argjson dag "$raw_json" \
    --arg receipt "$receipt_path" \
    --arg exec_repo "$exec_repo" \
    --argjson admission "$admission_json" \
    '{dag: $dag, receipt: $receipt, execution_repo: $exec_repo, admission: $admission}'
}

build_dag_container_json() {
  local concert_id=$1
  local roadmap=$2
  local source_kind=$3
  local receipt=$4
  local dag_json=$5
  local execution_repo=${6:-}
  local admission_json=${7:-}

  if [[ -z $admission_json ]]; then
    admission_json=$(build_admission_from_dag_only "$dag_json" '{}' 0)
  fi

  local captured_at canon_dag dag_sha
  captured_at=$(symphony_now_iso)
  canon_dag=$(jq -cS '.' <<<"$dag_json")
  dag_sha=$(sha256_text "$canon_dag")

  jq -n \
    --arg concert_id "$concert_id" \
    --arg roadmap "$roadmap" \
    --arg captured_at "$captured_at" \
    --arg source "$source_kind" \
    --arg dag_sha256 "$dag_sha" \
    --arg receipt "$receipt" \
    --arg exec_repo "$execution_repo" \
    --argjson dag "$dag_json" \
    --argjson admission "$admission_json" \
    '{
      schema_version: 2,
      concert_id: $concert_id,
      roadmap: (if ($roadmap | length) > 0 then $roadmap else null end),
      execution_repo: (if ($exec_repo | length) > 0 then $exec_repo else null end),
      captured_at: $captured_at,
      source: $source,
      dag_sha256: $dag_sha256,
      receipt: (if ($receipt | length) > 0 then $receipt else null end),
      admission: $admission,
      dag: $dag
    }'
}

# Authoritative frontier and admission evaluation:
# - Uses qualified owner/repo#N keys everywhere (never bare issue_num collisions).
# - Enforces execution_repo scope when declared (foreign nodes remain prerequisites only).
# - Enforces transitive prerequisite satisfaction and ejection_holds (no downstream unlock
#   through stale boarded tasks).
# - Enforces Taskalisk dispatch holds (status_blocked, lifecycle withhold_dispatch) and
#   active resource reservations (.holds exact + subtree prefix, .meters capacities).
compute_frontier_details_json() {
  local dag_container=$1
  local state_json=$2
  local all_claims_json=$3
  local other_merged_json=$4

  jq -n \
    --argjson dag_doc "$dag_container" \
    --argjson state "$state_json" \
    --argjson claims "$all_claims_json" \
    --argjson other_merged "$other_merged_json" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    def repo_of($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then ($s | split("#")[0] | ascii_downcase) else "" end;
    def norm_meters($ms):
      [($ms // [])[] |
        if type == "object" then
          {name: (.name | tostring), slots: ((.slots // 1) | tonumber)}
        elif type == "string" then
          if contains("*") then
            (split("*")) as $p | {name: $p[0], slots: ($p[1] | tonumber)}
          else
            {name: ., slots: 1}
          end
        else empty
        end
      ]
      | reduce .[] as $m ({}; .[$m.name] = ((.[$m.name] // 0) + $m.slots))
      | to_entries | map({name: .key, slots: .value}) | sort_by(.name);
    def trim_slash($k): ($k | sub("/+$"; ""));
    def is_host_key($k): ($k | startswith("host/"));
    def hold_conflicts($repoA; $kA; $repoB; $kB):
      if is_host_key($kA) != is_host_key($kB) then false
      elif (is_host_key($kA) | not) and ($repoA != "") and ($repoB != "") and ($repoA != $repoB) then false
      else
        (trim_slash($kA)) as $tA
        | (trim_slash($kB)) as $tB
        | ($kA == $kB)
          or ($tA == $tB)
          or (($kA | endswith("/")) and ($kB | startswith($kA)))
          or (($kB | endswith("/")) and ($kA | startswith($kB)))
          or ($kB | startswith($tA + "/"))
          or ($kA | startswith($tB + "/"))
      end;

    ($dag_doc.dag) as $dag
    | ($dag.nodes // []) as $nodes
    | (($dag.edges.declared // $dag.edges.reduced // []) + ($dag.edges.reduced // []))
      | map({from: norm_id(.from), to: norm_id(.to)})
      | unique_by("\(.from)->\(.to)") as $edges
    | def reachable($frontier; $seen):
        if ($frontier | length) == 0 then $seen
        else
          ([$edges[] | select(.from as $f | ($frontier | index($f)) != null) | .to] | unique
           | map(select(. as $x | ($seen | index($x)) == null))) as $next
          | reachable($next; ($seen + $next) | unique)
        end;

    (($state.execution_repo // $dag_doc.execution_repo // $dag.source.repository // "") | ascii_downcase) as $exec_repo
    | (($state.merged_tasks // []) | map(norm_id(.))) as $merged
    | (($other_merged // []) | map(norm_id(.))) as $other_m
    | (($state.parked_tasks // {}) | keys | map(norm_id(.))) as $parked
    | (($state.ejection_holds // {}) | with_entries(.key = norm_id(.key))) as $ej_holds
    | ($ej_holds | keys) as $ej_held_ids
    | ($claims | map(norm_id(.issue))) as $claimed_ids
    | ($nodes | map(select(.state == "done") | norm_id(.id))) as $done_in_dag
    | ($nodes | map(norm_id(.id)) | unique) as $all_node_ids

    # Transitive prerequisite satisfaction: any node unsatisfied, parked, or ejection-held
    # taints all of its descendants so stale boarded intermediates cannot unlock downstream work.
    | (($done_in_dag + $merged) | unique
       | map(select(. as $x | (($parked | index($x)) == null) and (($ej_held_ids | index($x)) == null)))) as $base_sat
    | ((($all_node_ids | map(select(. as $x | ($base_sat | index($x)) == null))) + $parked + $ej_held_ids) | unique) as $unsat_seeds
    | (($unsat_seeds + reachable($unsat_seeds; [])) | unique) as $tainted
    | ($base_sat | map(select(. as $x | ($tainted | index($x)) == null))) as $effective_satisfied

    | (($merged + $other_m + $parked + $claimed_ids) | unique) as $excluded_ids
    | (($dag.critical_path // []) | map(norm_id(.))) as $cpath
    | (($dag.frontier // []) | map(norm_id(.))) as $orig_frontier

    # Admission metadata: merge dag_doc.admission.nodes with inline node fields as fallback.
    | (($dag_doc.admission.nodes // {}) | with_entries(.key = norm_id(.key))) as $adm_nodes
    | (reduce $nodes[] as $n ({}; .[norm_id($n.id)] = $n)) as $dag_node_map
    | (($dag_doc.admission.sem_capacities // {}) + ($state.sem_capacities // {})) as $sem_caps

    | def node_holds($nid):
        ($adm_nodes[$nid].holds // $dag_node_map[$nid].holds // []);
      def node_meters($nid):
        norm_meters($adm_nodes[$nid].meters // $dag_node_map[$nid].meters // []);
      def node_dispatch_holds($nid; $node):
        (
          ($adm_nodes[$nid].dispatch_holds // [])
          + (if (($adm_nodes[$nid].status // $node.status // "") == "blocked") then ["status_blocked"] else [] end)
          + (if ($node.dispatch_hold // null) != null and ($node.dispatch_hold != false) then
               [(if ($node.dispatch_hold | type) == "string" then $node.dispatch_hold else "dispatch_hold" end)]
             else [] end)
          + (if ($node.dispatch_holds | type) == "array" then $node.dispatch_holds else [] end)
          + (if ($ej_holds[$nid] != null) then ["ejection_hold:\($ej_holds[$nid].reason // "prerequisite ejected")"] else [] end)
        ) | unique;

    # Active resource reservations across all live claims (both local and fetched remote).
    # Conservatively retain both the claim snapshot AND any refreshed node requirements:
    # union of holds, and per-meter max(snapshot_slots, refreshed_slots).
    ([
        $claims[] as $c
        | (norm_id($c.issue)) as $cid
        | (repo_of($c.issue)) as $crepo
        | (((($c.holds // []) + node_holds($cid)) | unique)[]) as $hk
        | {issue: $c.issue, repo: $crepo, key: $hk}
      ]) as $active_holds
    | (reduce $claims[] as $c ({};
        (norm_id($c.issue)) as $cid
        | (reduce (norm_meters($c.meters // []))[] as $m ({}; .[$m.name] = $m.slots)) as $snap_m
        | (reduce (node_meters($cid))[] as $m ({}; .[$m.name] = $m.slots)) as $curr_m
        | ((($snap_m | keys) + ($curr_m | keys)) | unique) as $mnames
        | reduce $mnames[] as $mn (.;
            (($snap_m[$mn] // 0) as $s | ($curr_m[$mn] // 0) as $r | if $s > $r then $s else $r end) as $eff
            | .[$mn] = ((.[$mn] // 0) + $eff)
          )
      )) as $active_meters

    | [
        $nodes[]
        | . as $node
        | (norm_id($node.id)) as $nid
        | (repo_of($node.id)) as $nrepo
        | select((.state // "") != "done")
        | select((.opaque // false) == false)
        | select((.untrusted // false) == false)
        | select($exec_repo == "" or $nrepo == "" or $nrepo == $exec_repo)
        | select(($excluded_ids | index($nid)) == null)
        | ($edges | map(select(.to == $nid) | .from) | unique) as $prereqs
        | select(($prereqs | all(. as $p | ($effective_satisfied | index($p)) != null)))
        | (.id | tostring | split("#") | last) as $num_str
        | ($edges | map(select(.from == $nid) | .to) | unique | length) as $unlocks
        | (($orig_frontier | index($nid)) // 999999) as $orig_idx
        | (node_holds($nid)) as $nholds
        | (node_meters($nid)) as $nmeters
        | (node_dispatch_holds($nid; $node)) as $dholds
        | ([
            $nholds[] as $hk
            | $active_holds[] as $ah
            | select(hold_conflicts($nrepo; $hk; $ah.repo; $ah.key))
            | "holds conflict: \($hk) overlaps \($ah.key) held by \($ah.issue)"
          ] | unique) as $hold_conflicts
        | ([
            $nmeters[] as $m
            | ($sem_caps[$m.name] // 1) as $cap
            | ($active_meters[$m.name] // 0) as $used
            | select(($used + $m.slots) > $cap)
            | "meter \($m.name) capacity exceeded (used \($used) + need \($m.slots) > capacity \($cap))"
          ] | unique) as $meter_conflicts
        | (
            ($dholds | map("dispatch hold: \(.)"))
            + $hold_conflicts
            + $meter_conflicts
          ) as $reasons
        | {
            id: $node.id,
            issue_num: ($num_str | tonumber? // 0),
            title: ($node.title // ""),
            wave: ($node.wave // 0),
            rank: $node.rank,
            on_critical_path: (($cpath | index($nid)) != null),
            unlocks_count: $unlocks,
            holds: $nholds,
            meters: $nmeters,
            reasons: $reasons,
            _sort_rank: ($node.rank // 999999),
            _sort_orig: $orig_idx
          }
      ]
    | sort_by([._sort_rank, ._sort_orig, .wave, (if .on_critical_path then 0 else 1 end), (-.unlocks_count), .issue_num, .id])
    | map(del(._sort_rank, ._sort_orig)) as $ready
    | {
        eligible: [$ready[] | select((.reasons | length) == 0) | del(.reasons)],
        withheld: [$ready[] | select((.reasons | length) > 0)],
        effective_satisfied: $effective_satisfied,
        tainted: $tainted
      }
    '
}

compute_frontier_json() {
  local dag_container=$1
  local state_json=$2
  local all_claims_json=$3
  local other_merged_json=$4
  compute_frontier_details_json "$dag_container" "$state_json" "$all_claims_json" "$other_merged_json" | jq '.eligible'
}

# Names every rule that keeps an issue off the eligible frontier, as [{rule, detail}] with the
# most specific rule first. <details> is the compute_frontier_details_json result for the same
# inputs: it stays the only authority on eligibility, and this function only explains it.
explain_inadmissible_json() {
  local dag_container=$1
  local state_json=$2
  local all_claims_json=$3
  local other_merged_json=$4
  local details_json=$5
  local canonical_issue=$6

  jq -n \
    --argjson dag_doc "$dag_container" \
    --argjson state "$state_json" \
    --argjson claims "$all_claims_json" \
    --argjson other_merged "$other_merged_json" \
    --argjson details "$details_json" \
    --arg target "$canonical_issue" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    def withheld_rule($reason):
      if ($reason | startswith("dispatch hold: ejection_hold:")) then "ejection-hold"
      elif ($reason | startswith("dispatch hold: ")) then "dispatch-hold"
      elif ($reason | startswith("holds conflict: ")) then "holds-conflict"
      else "meter-capacity"
      end;
    (norm_id($target)) as $nid
    | ($dag_doc.dag) as $dag
    | ([($dag.nodes // [])[] | select(norm_id(.id) == $nid)] | .[0]) as $node
    | (($state.execution_repo // $dag_doc.execution_repo // $dag.source.repository // "")) as $exec_repo
    | ($nid | split("#")[0]) as $repo
    | ($details.effective_satisfied // []) as $satisfied
    | ([(($dag.edges.declared // $dag.edges.reduced // []) + ($dag.edges.reduced // []))[]
        | select(norm_id(.to) == $nid) | .from
        | select(norm_id(.) as $p | ($satisfied | index($p)) == null)] | unique) as $unsatisfied
    | ([($details.withheld // [])[] | select(norm_id(.id) == $nid) | .reasons[]]) as $withheld
    | [
        (if $node == null then {rule: "unknown-issue", detail: "\($target) is not in the concert DAG"} else empty end),
        ($claims[] | select(norm_id(.issue // "") == $nid)
          | {rule: "already-claimed", detail: "claimed by \(.holder // "unknown") in concert \(.concert_id // "unknown")"}),
        (($state.ejection_holds // {}) | to_entries[] | select(norm_id(.key) == $nid)
          | {rule: "ejection-hold", detail: "\(.key) is held: \(.value.reason // "prerequisite ejected")"}),
        (if (($state.merged_tasks // []) | any(norm_id(.) == $nid)) then
           {rule: "already-boarded", detail: "\($target) is already boarded in this concert"}
         elif ($other_merged | any(norm_id(.) == $nid)) then
           {rule: "already-boarded", detail: "\($target) is already boarded in another concert"}
         else empty end),
        (($state.parked_tasks // {}) | to_entries[] | select(norm_id(.key) == $nid)
          | {rule: "parked", detail: "parked by ticket \(.value.ticket_id // "unknown"): \(.value.reason // "no reason recorded")"}),
        (if $node == null then empty
         else
           (if ($node.state // "") == "done" then {rule: "done", detail: "\($target) is done in the DAG"} else empty end),
           (if ($node.opaque // false) then {rule: "opaque", detail: "\($target) is an opaque node"} else empty end),
           (if ($node.untrusted // false) then {rule: "untrusted", detail: "\($target) is an untrusted node"} else empty end),
           (if $exec_repo != "" and ($nid | contains("#")) and $repo != ($exec_repo | ascii_downcase) then
              {rule: "execution-scope", detail: "the concert executes only \($exec_repo)"}
            else empty end)
         end),
        (if ($unsatisfied | length) > 0 then
           {rule: "prerequisites", detail: "unsatisfied or held prerequisite(s): \($unsatisfied | join(", "))"}
         else empty end),
        ($withheld[] | {rule: withheld_rule(.), detail: .} | select(.rule != "ejection-hold"))
      ]
    | if length == 0 then
        [{rule: "not-on-frontier", detail: "\($target) is not on the admissible frontier"}]
      else . end
    '
}

# Checks whether all direct (and therefore transitive) prerequisites of an issue
# are satisfied and free of ejection holds.
check_prereqs_satisfied_json() {
  local dag_container=$1
  local state_json=$2
  local canonical_issue=$3

  local details
  details=$(compute_frontier_details_json "$dag_container" "$state_json" '[]' '[]')

  jq -n \
    --argjson dag_doc "$dag_container" \
    --argjson details "$details" \
    --arg target "$canonical_issue" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    (($dag_doc.dag.edges.declared // $dag_doc.dag.edges.reduced // []) + ($dag_doc.dag.edges.reduced // []))
    | unique_by("\(norm_id(.from))->\(norm_id(.to))") as $edges
    | (norm_id($target)) as $tnorm
    | ($details.effective_satisfied // []) as $sat
    | ([$edges[] | select(norm_id(.to) == $tnorm) | .from] | unique) as $prereqs
    | ([$prereqs[] | select(norm_id(.) as $p | ($sat | index($p)) == null)]) as $unsat
    | {
        ok: (($unsat | length) == 0),
        unsatisfied: $unsat
      }
    '
}

compute_impacted_downstream_json() {
  local dag_container=$1
  local state_json=$2
  local all_claims_json=$3
  local root_issue=$4

  jq -n \
    --argjson dag_doc "$dag_container" \
    --argjson state "$state_json" \
    --argjson claims "$all_claims_json" \
    --arg root "$root_issue" \
    '
    def norm_id($id):
      ($id | tostring) as $s
      | if ($s | contains("#")) then
          ($s | split("#")) as $p
          | "\($p[0] | ascii_downcase)#\(($p[1] | tonumber? // $p[1]))"
        else
          ($s | ascii_downcase)
        end;
    (($dag_doc.dag.edges.declared // $dag_doc.dag.edges.reduced // []) + ($dag_doc.dag.edges.reduced // []))
    | unique_by("\(norm_id(.from))->\(norm_id(.to))") as $edges
    | ($dag_doc.dag.nodes // [] | reduce .[] as $n ({}; .[norm_id($n.id)] = $n.id)) as $canon_map
    | def reachable($frontier; $seen):
        if ($frontier | length) == 0 then $seen
        else
          ([$edges[] | select(norm_id(.from) as $f | ($frontier | index($f)) != null) | norm_id(.to)] | unique
           | map(select(. as $x | ($seen | index($x)) == null))) as $next
          | reachable($next; ($seen + $next) | unique)
        end;
    reachable([norm_id($root)]; []) as $desc_norm
    | ($desc_norm | map($canon_map[.] // .)) as $descendants
    | ($state.merged_tasks // []) as $merged
    | ($merged | map(norm_id(.))) as $merged_norm
    | ($claims | map(.issue)) as $claimed
    | ($claimed | map(norm_id(.))) as $claimed_norm
    | {
        all_descendants: $descendants,
        impacted_merged: [$descendants[] | select(norm_id(.) as $d | ($merged_norm | index($d)) != null)],
        impacted_claimed: [$descendants[] | select(norm_id(.) as $d | ($claimed_norm | index($d)) != null)],
        impacted: [$descendants[] | select(norm_id(.) as $d | (($merged_norm | index($d)) != null) or (($claimed_norm | index($d)) != null))] | unique
      }
    '
}

next_train_slug() {
  local current_slug=$1
  local alphabet="abcdefghijklmnopqrstuvwxyz"
  local single_lower='^[a-y]$'
  if [[ $current_slug =~ $single_lower ]]; then
    local prefix="${alphabet%%"${current_slug}"*}"
    local next_idx=$((${#prefix} + 1))
    printf '%s\n' "${alphabet:next_idx:1}"
    return 0
  fi
  if [[ $current_slug == "z" ]]; then
    printf 't27\n'
    return 0
  fi
  local tnum_pattern='^t([0-9]+)$'
  if [[ $current_slug =~ $tnum_pattern ]]; then
    local n=$((10#${BASH_REMATCH[1]} + 1))
    printf 't%d\n' "$n"
    return 0
  fi
  printf '%s-next\n' "$current_slug"
}
