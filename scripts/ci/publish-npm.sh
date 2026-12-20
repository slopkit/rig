#!/usr/bin/env bash
# Build client/ and publish @slopkit/runtime-client to this project's GitLab
# npm registry with Bun, tolerating a version that is already published. When
# NPM_TOKEN is set (a masked, protected npm token with write access to
# @slopkit), the same build is published to npmjs.org too, so packages that
# depend on the client (@slopkit/agency) install without access to this GitLab.
#
# Publishing with Bun (already installed by install-bun.sh) means no Node/npm
# has to be built. Bun resolves registry and auth from the workspace-root
# `.npmrc`, not the member's, so this writes it at the checkout root.
#
# Reads: CI_API_V4_URL, CI_PROJECT_ID, CI_SERVER_HOST, CI_JOB_TOKEN, and
# NPM_TOKEN when set.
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

if [ -z "${NPM_TOKEN:-}" ]; then
  echo "NPM_TOKEN is not set: published to the GitLab registry only"
  exit 0
fi
# The scope, the publishConfig and the flag all name npmjs.org: Bun reads the
# scope's registry from .npmrc and the package's publishConfig, and either
# would otherwise send this publish back to GitLab.
npmjs="https://registry.npmjs.org/"
{
  printf '@slopkit:registry=%s\n' "$npmjs"
  printf '//registry.npmjs.org/:_authToken=%s\n' "$NPM_TOKEN"
} > "$root/.npmrc"
bun -e '
  const [path, registry] = process.argv.slice(1);
  const pkg = await Bun.file(path).json();
  pkg.publishConfig = { ...pkg.publishConfig, registry };
  await Bun.write(path, JSON.stringify(pkg, null, 2) + "\n");
' package.json "$npmjs"
bun publish --ignore-scripts --access public --registry "$npmjs" "${republish[@]}"
rm -f "$root/.npmrc"
echo "published @slopkit/runtime-client to npmjs.org"
