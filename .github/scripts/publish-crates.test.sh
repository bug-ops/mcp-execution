#!/usr/bin/env bash
# Tests publish-crates.sh without uploading: once against the real workspace metadata,
# then with stub `cargo` and `curl` commands that simulate the registry.
set -euo pipefail
# An inherited override would hide a script that no longer sets it.
unset CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE

script="$(cd "$(dirname "$0")" && pwd)/publish-crates.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

die() {
  echo "FAIL: $1" >&2
  cat "$tmp/log" >&2 2>/dev/null || true
  exit 1
}

# Real workspace: every crate once, each versioned workspace dependency first.
order="$("$script" --order)"
cargo metadata --no-deps --format-version 1 | jq -e --arg order "$order" '
  ($order | split("\n")) as $o
  | (.packages | map(.name)) as $members
  | ($o | sort) == ([.packages[] | select(.publish != []) | .name] | sort)
    and all(.packages[] | select(.publish != []);
      .name as $n
      | all(.dependencies[]
          | select(.path != null and (.kind != "dev" or .req != "*") and .name != $n and IN(.name; $members[]));
          .name as $d | ($o | index($d)) < ($o | index($n))))' >/dev/null ||
  die "workspace publish order violates a dependency: $order"

mkdir "$tmp/bin"
cat >"$tmp/bin/cargo" <<'STUB'
#!/usr/bin/env bash
if [[ "$1" == metadata ]]; then
  cat "$STATE/metadata.json"
  exit 0
fi
name="$3"
[[ "$*" == "publish --package $name --locked" ]] || exit 64
# A sibling published minutes ago is rejected by the cooldown in .cargo/config.toml.
[[ "${CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE:-}" == allow ]] || exit 65
echo "$name" >>"$STATE/calls"
[[ -e "$STATE/fail-$name" ]] && exit 101
[[ -e "$STATE/never-indexed-$name" ]] || touch "$STATE/index/$name"
STUB
cat >"$tmp/bin/curl" <<'STUB'
#!/usr/bin/env bash
while [[ $# -gt 1 ]]; do
  if [[ "$1" == -o ]]; then out="$2"; fi
  shift
done
name="${1##*/}"
if [[ -e "$STATE/registry-down" ]]; then
  printf 500
elif [[ -e "$STATE/index/$name" ]]; then
  echo '{"vers":"1.0.0"}' >"$out"
  printf 200
else
  printf 404
fi
STUB
chmod +x "$tmp/bin/cargo" "$tmp/bin/curl"

# package <name> [<dependency>:<kind>:<requirement>]...
package() {
  local name="$1"
  shift
  jq -n --arg name "$name" '{name: $name, version: "1.0.0", publish: null,
    dependencies: [$ARGS.positional[] | split(":")
      | {name: .[0], kind: (if .[1] == "normal" then null else .[1] end), req: .[2], path: "/ws/\(.[0])"}]}' \
    --args "$@"
}

fresh() {
  export STATE="$tmp/state"
  rm -rf "$STATE"
  mkdir -p "$STATE/index"
  : >"$STATE/calls"
  jq -s '{packages: .}' >"$STATE/metadata.json"
}

run() {
  PATH="$tmp/bin:$PATH" QUERY_DELAY=0 POLL_INTERVAL=0 AVAILABLE_TIMEOUT=0 \
    "$script" "$@" >"$tmp/log" 2>&1
}

calls() { tr '\n' ' ' <"$STATE/calls"; }

# `aaa` needs `ccc` through a versioned dev-dependency and `bbb` through a build dependency.
# The path-only dev-dependency of `ccc` on `aaa` must not turn that into a cycle.
graph() {
  package aaa "ccc:dev:^1.0.0" "bbb:build:^1.0.0"
  package bbb "ccc:normal:^1.0.0"
  package ccc "aaa:dev:*"
}

fresh < <(graph)
run || die "full publish failed"
[[ "$(calls)" == "ccc bbb aaa " ]] || die "wrong order: $(calls)"

fresh < <(graph)
touch "$STATE/index/ccc"
run || die "partial publish failed"
[[ "$(calls)" == "bbb aaa " ]] || die "published version not skipped: $(calls)"
grep -q 'skipped (already on crates.io): ccc@1.0.0' "$tmp/log" || die "skipped crate not listed"

fresh < <(graph)
touch "$STATE/index/aaa" "$STATE/index/bbb" "$STATE/index/ccc"
run || die "nothing to publish must succeed"
[[ -z "$(calls)" ]] || die "published although nothing was left"

fresh < <(graph)
run --plan || die "plan failed"
[[ -z "$(calls)" ]] || die "--plan uploaded"

fresh < <(
  package aaa "bbb:normal:^1.0.0"
  package bbb "aaa:dev:^1.0.0"
  package ccc
)
run && die "cycle accepted"
grep -q 'dependency cycle among: aaa, bbb' "$tmp/log" || die "cycle not reported"
[[ -z "$(calls)" ]] || die "uploaded despite a cycle"

fresh < <(
  package aaa "bbb:normal:^1.0.0"
  package bbb | jq '.publish = []'
)
run && die "unpublishable dependency accepted"
[[ -z "$(calls)" ]] || die "uploaded despite an unpublishable dependency"

fresh < <(graph)
touch "$STATE/registry-down"
run && die "unknown registry state accepted"
[[ -z "$(calls)" ]] || die "uploaded with an unknown registry state"

fresh < <(graph)
touch "$STATE/fail-bbb"
run && die "failed publish accepted"
[[ "$(calls)" == "ccc bbb " ]] || die "continued after a failure: $(calls)"
grep -q 'published: ccc@1.0.0' "$tmp/log" || die "published crate not listed"
grep -q 'failed: bbb@1.0.0' "$tmp/log" || die "failed crate not listed"

fresh < <(graph)
touch "$STATE/never-indexed-ccc"
run && die "index timeout accepted"
[[ "$(calls)" == "ccc " ]] || die "dependent uploaded before its dependency was indexed: $(calls)"

echo "publish-crates.sh: all tests passed"
