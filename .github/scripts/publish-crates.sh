#!/usr/bin/env bash
# Publish the workspace crates to crates.io one by one, in dependency order.
# Versions already on the registry are skipped, so a re-run completes a partial publish.
#
# Usage: publish-crates.sh [--order|--plan]
#   --order  print the publish order and exit (no network, no upload)
#   --plan   print what would be published or skipped and exit (no upload)
# Environment: CARGO_REGISTRY_TOKEN (publishing only); QUERY_ATTEMPTS, QUERY_DELAY,
#   AVAILABLE_TIMEOUT and POLL_INTERVAL (seconds).
set -euo pipefail

mode="${1:-publish}"
if [[ $# -gt 1 || ! "$mode" =~ ^(publish|--order|--plan)$ ]]; then
  echo "usage: $0 [--order|--plan]" >&2
  exit 2
fi

query_attempts="${QUERY_ATTEMPTS:-5}"
query_delay="${QUERY_DELAY:-5}"
available_timeout="${AVAILABLE_TIMEOUT:-600}"
poll_interval="${POLL_INTERVAL:-10}"

# One "name version dependencies" line per publishable crate, dependencies first.
# A dev-dependency without a version requirement ("*") is stripped on publish, so it adds no edge.
crate_order() {
  cargo metadata --no-deps --format-version 1 | jq -r '
    def order($done; $rest):
      if ($rest | length) == 0 then $done
      else
        ($done | map(.name)) as $have
        | [$rest[] | select((.deps - $have) == [])] as $ready
        | if ($ready | length) == 0 then
            error("dependency cycle among: " + ($rest | map(.name) | join(", ")))
          else order($done + ($ready | sort_by(.name)); $rest - $ready)
          end
      end;
    (.packages | map(.name)) as $members
    | [.packages[] | select(.publish == null or (.publish | index("crates-io")))] as $publishable
    | ($publishable | map(.name)) as $names
    | [$publishable[]
        | .name as $self
        | {name, version, deps: ([.dependencies[]
            | select(.path != null and .name != $self)
            | select(.kind != "dev" or .req != "*")
            | .name
            | select(IN($members[]))] | unique)}] as $nodes
    | [$nodes[] | .name as $n | (.deps - $names)[] | "\($n) depends on \(.)"] as $blocked
    | if ($blocked | length) > 0 then error("unpublishable dependency: " + ($blocked | join(", "))) else . end
    | order([]; $nodes)
    | if length == 0 or length != ($names | unique | length) then
        error("publish order does not contain every publishable crate exactly once")
      else .[] | [.name, .version, (.deps | join(" "))] | @tsv
      end'
}

# Prints "yes" or "no"; fails when the registry state cannot be determined.
is_published() {
  local name="$1" version="$2" lower prefix code answer attempt
  lower="$(tr '[:upper:]' '[:lower:]' <<<"$name")"
  case ${#lower} in
    1 | 2) prefix="${#lower}" ;;
    3) prefix="3/${lower:0:1}" ;;
    *) prefix="${lower:0:2}/${lower:2:2}" ;;
  esac

  for ((attempt = 1; attempt <= query_attempts; attempt++)); do
    # curl leaves the file untouched on an empty body; a stale one must not answer.
    rm -f "$work/index"
    code="$(curl -sS --max-time 30 -H 'User-Agent: crate-release-script' -o "$work/index" \
      -w '%{http_code}' "https://index.crates.io/$prefix/$lower")" || code="000"
    case "$code" in
      404)
        echo no
        return 0
        ;;
      200)
        if answer="$(jq -rs --arg v "$version" '
          if length == 0 or any(.[]; (.vers | type) != "string") then error("not an index file")
          elif any(.[]; .vers == $v) then "yes"
          else "no"
          end' "$work/index")"; then
          echo "$answer"
          return 0
        fi
        ;;
    esac
    echo "index query for $name failed (HTTP $code), attempt $attempt of $query_attempts" >&2
    if ((attempt < query_attempts)); then
      sleep "$query_delay"
    fi
  done
  return 1
}

wait_until_available() {
  local name="$1" version="$2" start="$SECONDS" answer
  while true; do
    answer="$(is_published "$name" "$version")" || answer=unknown
    if [[ "$answer" == "yes" ]]; then
      return 0
    fi
    if ((SECONDS - start >= available_timeout)); then
      echo "::error::$name $version is not available in the index after ${available_timeout}s" >&2
      return 1
    fi
    echo "waiting for $name $version to appear in the index"
    sleep "$poll_interval"
  done
}

work="$(mktemp -d)"
published=""
skipped=""
failed=""

summary() {
  local status=$?
  rm -rf "$work"
  if [[ "$mode" == "publish" ]]; then
    echo "published:${published:- none}"
    echo "skipped (already on crates.io):${skipped:- none}"
    echo "failed:${failed:- none}"
  fi
  exit "$status"
}
trap summary EXIT

crate_order >"$work/order"

if [[ "$mode" == "--order" ]]; then
  cut -f1 "$work/order"
  exit 0
fi

# Every registry state is resolved before the first upload.
: >"$work/pending"
while IFS=$'\t' read -r name version deps; do
  if ! answer="$(is_published "$name" "$version")"; then
    failed=" $name@$version"
    echo "::error::cannot determine whether $name $version is published"
    exit 1
  fi
  if [[ "$answer" == "yes" ]]; then
    skipped="$skipped $name@$version"
    echo "skip $name $version"
  else
    printf '%s\t%s\t%s\n' "$name" "$version" "$deps" >>"$work/pending"
    echo "publish $name $version"
  fi
done <"$work/order"

if [[ "$mode" == "--plan" ]]; then
  exit 0
fi

# fd 3 keeps cargo from consuming the crate list on stdin.
while IFS=$'\t' read -r name version deps <&3; do
  for dep in $deps; do
    dep_version="$(awk -F'\t' -v name="$dep" '$1 == name { print $2 }' "$work/order")"
    if ! wait_until_available "$dep" "$dep_version"; then
      failed=" $name@$version"
      exit 1
    fi
  done
  # The cooldown in .cargo/config.toml would reject the siblings published just before this crate.
  if ! CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo publish --package "$name" --locked; then
    failed=" $name@$version"
    echo "::error::publishing $name $version failed"
    exit 1
  fi
  published="$published $name@$version"
done 3<"$work/pending"
