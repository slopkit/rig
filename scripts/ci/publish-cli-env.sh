#!/usr/bin/env bash
# Sourced. Point the release CLI's baked runtime URL at this pipeline's
# runtime package and create the artifact directory:
#
#   . scripts/ci/publish-cli-env.sh
#
# Reads: CI_API_V4_URL, CI_PROJECT_ID, RIG_RELEASE_VERSION. Exports
# RIG_RUNTIME_DOWNLOAD_URL and creates dist/.
set -euo pipefail
export RIG_RUNTIME_DOWNLOAD_URL="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/rig-runtime/${RIG_RELEASE_VERSION}"
mkdir -p dist
