#!/usr/bin/env bash
# Build the portable static-musl Linux MR CLI, baking this pipeline's runtime
# URL so the MR CLI pulls the MR runtime. Run with bash: nothing after it reads
# its exports.
#
# Reads: CI_API_V4_URL, CI_PROJECT_ID, CI_COMMIT_SHA. Exports
# RIG_RUNTIME_DOWNLOAD_URL; writes dist/rig-linux-x64 and dist/rig-linux-arm64.
set -euo pipefail
# Bake this pipeline's runtime URL so the MR CLI pulls the MR runtime,
# and build a portable static-musl binary.
export RIG_RUNTIME_DOWNLOAD_URL="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/rig-runtime/${CI_COMMIT_SHA}"
echo "RIG_RUNTIME_DOWNLOAD_URL=${RIG_RUNTIME_DOWNLOAD_URL}"
bash scripts/build-rig-musl.sh x86_64-unknown-linux-musl dist/rig-linux-x64
bash scripts/build-rig-musl.sh aarch64-unknown-linux-musl dist/rig-linux-arm64
bash scripts/rig-cli-metrics.sh dist/rig-linux-x64
ls -lh dist/rig-linux-*
