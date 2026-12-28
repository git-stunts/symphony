# shellcheck shell=bash
# Taskalisk DAG loading, validation, rolling frontier computation, and downstream impact analysis.

validate_dag_json() {
  local raw_json=$1
  if ! jq -e '
    type == "object"
    and (.nodes | type == "array")
    and (.edges | type == "object")
    and (((.edges.declared | type == "array") or (.edges.reduced | type == "array")))
  ' >/dev/null 2>&1 <<<"$raw_json"; then
    die "invalid Taskalisk dag.json: expected object with .nodes array and .edges.{declared|reduced} array" 2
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

load_dag_from_taskalisk() {
  local roadmap=${1:-}
  require_taskalisk
  local -a plan_cmd=(taskalisk plan --repo .)
  if [[ -n $roadmap ]]; then
    plan_cmd+=(--root "$roadmap")
  fi

  local out
  if ! out=$("${plan_cmd[@]}"); then
    die "taskalisk plan failed; inspect stderr or pass --dag-file <path>" 1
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

  local raw_json
  raw_json=$(load_dag_from_file "$graph_path")
  jq -n --argjson dag "$raw_json" --arg receipt "$receipt_path" '{dag: $dag, receipt: $receipt}'
}

build_dag_container_json() {
  local concert_id=$1
  local roadmap=$2
  local source_kind=$3
  local receipt=$4
  local dag_json=$5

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
    --argjson dag "$dag_json" \
    '{
      schema_version: 1,
      concert_id: $concert_id,
      roadmap: (if ($roadmap | length) > 0 then $roadmap else null end),
      captured_at: $captured_at,
      source: $source,
      dag_sha256: $dag_sha256,
      receipt: (if ($receipt | length) > 0 then $receipt else null end),
      dag: $dag
    }'
}

compute_frontier_json() {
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
    ($dag_doc.dag) as $dag
    | ($dag.nodes // []) as $nodes
    | (($dag.edges.declared // $dag.edges.reduced // []) + ($dag.edges.reduced // [])) as $all_edges
    | ($all_edges | unique_by("\(.from)->\(.to)")) as $edges
    | ($state.merged_tasks // []) as $merged
    | ($state.parked_tasks // {} | keys) as $parked
    | ($claims | map(.issue)) as $claimed_ids
    | ($claims | map(.issue_num | tostring)) as $claimed_nums
    | ($nodes | map(select(.state == "done") | .id)) as $done_in_dag
    | (($done_in_dag + $merged) | unique) as $satisfied
    | (($merged + $other_merged + $parked + $claimed_ids) | unique) as $excluded_ids
    | ($dag.critical_path // []) as $cpath
    | ($dag.frontier // []) as $orig_frontier
    | [
        $nodes[]
        | . as $node
        | select(.state != "done")
        | select((.opaque // false) == false)
        | select((.untrusted // false) == false)
        | (.id | tostring | split("#") | last) as $num_str
        | select(($excluded_ids | index($node.id)) == null)
        | select(($claimed_nums | index($num_str)) == null)
        | ($edges | map(select(.to == $node.id) | .from) | unique) as $prereqs
        | select(($prereqs | all(. as $p | ($satisfied | index($p)) != null)))
        | ($edges | map(select(.from == $node.id) | .to) | unique | length) as $unlocks
        | (($orig_frontier | index($node.id)) // 999999) as $orig_idx
        | {
            id: $node.id,
            issue_num: ($num_str | tonumber? // 0),
            title: ($node.title // ""),
            wave: ($node.wave // 0),
            rank: $node.rank,
            on_critical_path: (($cpath | index($node.id)) != null),
            unlocks_count: $unlocks,
            _sort_rank: ($node.rank // 999999),
            _sort_orig: $orig_idx
          }
      ]
    | sort_by([._sort_rank, ._sort_orig, .wave, (if .on_critical_path then 0 else 1 end), (-.unlocks_count), .issue_num, .id])
    | map(del(._sort_rank, ._sort_orig))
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
    (($dag_doc.dag.edges.declared // $dag_doc.dag.edges.reduced // []) + ($dag_doc.dag.edges.reduced // []))
    | unique_by("\(.from)->\(.to)") as $edges
    | def reachable($frontier; $seen):
        if ($frontier | length) == 0 then $seen
        else
          ([$edges[] | select(.from as $f | ($frontier | index($f)) != null) | .to] | unique
           | map(select(. as $x | ($seen | index($x)) == null))) as $next
          | reachable($next; ($seen + $next) | unique)
        end;
    reachable([$root]; []) as $descendants
    | ($state.merged_tasks // []) as $merged
    | ($claims | map(.issue)) as $claimed
    | {
        all_descendants: $descendants,
        impacted_merged: [$descendants[] | select(. as $d | ($merged | index($d)) != null)],
        impacted_claimed: [$descendants[] | select(. as $d | ($claimed | index($d)) != null)],
        impacted: [$descendants[] | select(. as $d | (($merged | index($d)) != null) or (($claimed | index($d)) != null))] | unique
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
