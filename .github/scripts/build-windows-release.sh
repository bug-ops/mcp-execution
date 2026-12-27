#!/usr/bin/env bash
# Builds both release binaries for a Windows target with a static Visual C++ runtime and fails
# if either one still imports it: a clean Windows system has no redistributable.
#
# Usage: build-windows-release.sh <target-triple>
set -euo pipefail

target="${1:?usage: build-windows-release.sh <target-triple>}"

# The variable name carries the target triple, in capitals and with underscores.
triple="$(tr 'a-z-' 'A-Z_' <<< "$target")"
export "CARGO_TARGET_${triple}_RUSTFLAGS=-C target-feature=+crt-static"

for package in mcp-execution-cli mcp-execution-server; do
  cargo build --locked --release --target "$target" --package "$package"
done

for binary in mcp-execution-cli.exe mcp-execution-server.exe; do
  path="target/$target/release/$binary"
  test -f "$path"
  if grep -aqi 'vcruntime140' "$path"; then
    echo "::error::$binary imports the Visual C++ runtime"
    exit 1
  fi
done
