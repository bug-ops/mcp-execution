#!/usr/bin/env bash
# Builds both release binaries for a Linux target against the oldest supported glibc and runs
# them on a system that ships it. Needs zig, cargo-zigbuild and docker on a runner whose
# architecture matches the target.
#
# Usage: build-linux-release.sh <target-triple>
set -euo pipefail

target="${1:?usage: build-linux-release.sh <target-triple>}"
# The floor stated in README.md; change both together with the image.
glibc=2.28
# Ships glibc 2.28. Dependabot does not update this digest.
image=almalinux:8@sha256:768bedc30fe0a536adb0a65d2eddb7caad364e514fbddd0ae9e026975f590342

export CARGO_PROFILE_RELEASE_STRIP=symbols
for package in mcp-execution-cli mcp-execution-server; do
  cargo zigbuild --locked --release --target "$target.$glibc" --package "$package"
done

for binary in mcp-execution-cli mcp-execution-server; do
  docker run --rm -v "$PWD/target/$target/release:/release:ro" "$image" "/release/$binary" --version
done
