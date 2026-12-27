#!/usr/bin/env bash
# Tests wait-crate-readme.sh with a stub `curl` that simulates crates.io and its CDN.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/wait-crate-readme.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

die() {
  echo "FAIL: $1" >&2
  cat "$tmp/log" >&2 2>/dev/null || true
  exit 1
}

mkdir "$tmp/bin"
cat >"$tmp/bin/curl" <<'STUB'
#!/usr/bin/env bash
out=
url="${!#}"
while [[ $# -gt 1 ]]; do
  if [[ "$1" == -o ]]; then out="$2"; fi
  shift
done
echo "$url" >>"$STATE/calls"
case "$url" in
  https://crates.io/api/v1/crates/demo/1.2.3/readme)
    cat "$STATE/pointer"
    ;;
  https://static.crates.io/*)
    # Missing until the README was asked for often enough.
    echo >>"$STATE/fetches"
    (($(wc -l <"$STATE/fetches") > $(cat "$STATE/missing"))) || exit 22
    cp "$STATE/readme" "$out"
    ;;
  *) exit 6 ;;
esac
STUB
chmod +x "$tmp/bin/curl"

# fresh <rendered readme> [<fetches that fail first>] [<pointed-at url>]
fresh() {
  export STATE="$tmp/state"
  rm -rf "$STATE"
  mkdir -p "$STATE"
  : >"$STATE/calls"
  : >"$STATE/fetches"
  printf '%s\n' "$1" >"$STATE/readme"
  echo "${2:-0}" >"$STATE/missing"
  printf '{"url":"%s"}' "${3:-https://static.crates.io/readmes/demo/demo-1.2.3.html}" >"$STATE/pointer"
}

run() {
  PATH="$tmp/bin:$PATH" POLL_INTERVAL=0 README_TIMEOUT="${1:-5}" \
    "$script" demo 1.2.3 io.github.owner/demo >"$tmp/log" 2>&1
}

fresh '<p>mcp-name: io.github.owner/demo</p>'
run || die "a readme with the marker was not accepted"

fresh 'mcp-name: io.github.owner/demo' 2
run || die "a readme that appears late was not waited for"
[[ "$(grep -c static.crates.io "$STATE/calls")" == 3 ]] || die "unexpected number of fetches"

fresh '<p>mcp-name: io.github.owner/demo-other</p>'
run 0 && die "a longer name was accepted"

fresh '<p>mcp-name: ioXgithub.owner/demo</p>'
run 0 && die "the server name was read as a pattern"

fresh '<p>no marker</p>'
run 0 && die "a readme without the marker was accepted"
grep -q '::error::the README of demo 1.2.3' "$tmp/log" || die "timeout not reported"

fresh '<p>mcp-name: io.github.owner/demo</p>' 0 https://example.org/demo.html
run 0 && die "a readme on another host was accepted"
grep -q example.org "$STATE/calls" && die "another host was requested"

echo "wait-crate-readme.sh: all tests passed"
