#!/usr/bin/env bash
# Build client/ and publish @slopkit/runtime-client to this project's GitLab
# npm registry with Bun, tolerating a version that is already published.
#
# Publishing with Bun (already installed by install-bun.sh) means no Node/npm
# has to be built. Bun resolves registry and auth from the workspace-root
# `.npmrc`, not the member's, so this writes it at the checkout root.
#
# Reads: CI_API_V4_URL, CI_PROJECT_ID, CI_SERVER_HOST, CI_JOB_TOKEN.
set -euo pipefail

root="$PWD"
cd client
bun run build
registry="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/npm/"
{
  printf '@slopkit:registry=%s\n' "$registry"
  printf '//%s/api/v4/projects/%s/packages/npm/:_authToken=%s\n' \
    "$CI_SERVER_HOST" "$CI_PROJECT_ID" "$CI_JOB_TOKEN"
  printf '//%s/api/v4/projects/slopkit%%2Frig/packages/npm/:_authToken=%s\n' \
    "$CI_SERVER_HOST" "$CI_JOB_TOKEN"
} > "$root/.npmrc"
republish=()
if bun publish --help 2>&1 | grep -q -- '--tolerate-republish'; then
  republish+=(--tolerate-republish)
fi
bun publish --ignore-scripts --access public --registry "$registry" "${republish[@]}"
