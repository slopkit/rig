#!/usr/bin/env bash
# Build the macOS MR CLI, cross-compiled from Linux with zig, baking this
# pipeline's runtime URL. Run with bash: nothing after it reads its exports.
#
# Reads: CI_API_V4_URL, CI_PROJECT_ID, CI_COMMIT_SHA. Exports
# RIG_RUNTIME_DOWNLOAD_URL; writes dist/rig-darwin-arm64 and
# dist/rig-darwin-x64.
set -euo pipefail
export RIG_RUNTIME_DOWNLOAD_URL="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/rig-runtime/${CI_COMMIT_SHA}"
bash scripts/build-rig-darwin.sh aarch64-apple-darwin dist/rig-darwin-arm64
bash scripts/build-rig-darwin.sh x86_64-apple-darwin dist/rig-darwin-x64
ls -lh dist/rig-darwin-*
