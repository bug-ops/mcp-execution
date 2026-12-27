#!/usr/bin/env bash
# Waits until crates.io serves the rendered README of a crate version with the MCP Registry
# ownership marker: the registry reads exactly that before it accepts server.json, and the
# README can lag behind the index that publish-crates.sh waits for.
#
# Usage: wait-crate-readme.sh <crate> <version> <server-name>
# Environment: README_TIMEOUT and POLL_INTERVAL (seconds).
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <crate> <version> <server-name>" >&2
  exit 2
fi
crate="$1"
version="$2"
marker="mcp-name: $3"

timeout="${README_TIMEOUT:-600}"
poll_interval="${POLL_INTERVAL:-10}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fetch() {
  curl -sSf --max-time 30 --compressed -H 'User-Agent: crate-release-script' "$@"
}

# The two requests the registry makes: a JSON pointer, then the rendered page on the CDN.
readme_has_marker() {
  local url
  url="$(fetch -H 'Accept: application/json' \
    "https://crates.io/api/v1/crates/$crate/$version/readme" | jq -er .url)" || return 1
  if [[ "$url" != https://static.crates.io/* ]]; then
    echo "unexpected README location: $url" >&2
    return 1
  fi
  fetch -o "$work/readme.html" "$url" || return 1
  # The quoted marker is literal. The registry wants a boundary after the name.
  [[ "$(<"$work/readme.html")" =~ "$marker"([[:space:]]|\<|$) ]]
}

start="$SECONDS"
until readme_has_marker; do
  if ((SECONDS - start >= timeout)); then
    echo "::error::the README of $crate $version with '$marker' is not available after ${timeout}s" >&2
    exit 1
  fi
  echo "waiting for the README of $crate $version"
  sleep "$poll_interval"
done
echo "the README of $crate $version carries the marker"
