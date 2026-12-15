#!/usr/bin/env bash
# Upload the release CLI binaries and install.sh under the commit, `latest` and
# release-version tags, and the runtime archives under the version in VERSION.
#
# Reads: VERSION, RIG_RELEASE_VERSION, CI_COMMIT_SHORT_SHA, plus what
# upload-generic-package.sh reads.
set -euo pipefail

upload="$(dirname "${BASH_SOURCE[0]}")/upload-generic-package.sh"
version="$(cat VERSION)"
tags=("${CI_COMMIT_SHORT_SHA}" latest)
if [ -n "${RIG_RELEASE_VERSION:-}" ]; then tags+=("${RIG_RELEASE_VERSION}"); fi
for tag in "${tags[@]}"; do
  bash "$upload" rig "$tag" \
    dist/rig-linux-x64 dist/rig-linux-arm64 dist/rig-darwin-arm64 dist/rig-darwin-x64 \
    install.sh
done
bash "$upload" rig-runtime "$version" dist/rig-runtime-*.gz dist/rig-runtime-*.gz.sha256
