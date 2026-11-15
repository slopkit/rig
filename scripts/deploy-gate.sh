#!/usr/bin/env bash
#
# Decide whether the runtime image actually changed since the last deploy.
#
# The runtime image is `dist/rig-runtime-linux-x64.gz` (built by
# `build-linux-x64`) copied onto the pinned base image by `Dockerfile`, running
# the pod spec from `deploy.nix`. Its identity is the SHA-256 of those three
# files — not the commit SHA. A commit that only touches docs, the CLI, layers,
# agents, or bumps the release version produces the same bytes, so it deploys
# nothing and restarts no session.
#
# The image tag is exported as `GIT_COMMIT`, which the Push component uses for
# the image it builds and pushes (`ci/deploy.sh`: `$REGISTRY/$APP/$component:$COMMIT`).
#
# Writes `deploy-image.env` for the `wait` job, so a skipped deploy does not
# wait for a rollout that will not happen.
#
# The gate is fail-open: with no artifact or no readable deployment it says why
# and lets the deploy run.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
artifact="${RIG_IMAGE_ARTIFACT:-$root/dist/rig-runtime-linux-x64.gz}"
namespace="${RIG_DEPLOY_NAMESPACE:-slopkit-rig}"
deployment="${RIG_DEPLOY_DEPLOYMENT:-relay}"
env_file="$root/deploy-image.env"

skip=0
finish() {
  printf 'RIG_DEPLOY_SKIPPED=%s\n' "$1" >"$env_file"
  if [ -n "${GIT_COMMIT:-}" ]; then
    printf 'RIG_RUNTIME_IMAGE_TAG=%s\n' "$GIT_COMMIT" >>"$env_file"
  fi
  cat "$env_file"
  exit 0
}

if [ ! -f "$artifact" ]; then
  echo "deploy-gate: no $artifact; leaving the image tag commit-based"
  finish 0
fi

fingerprint="$(
  {
    sha256sum "$artifact" | awk '{print $1}'
    sha256sum "$root/Dockerfile" "$root/deploy.nix" | awk '{print $1}'
  } | sha256sum | awk '{print $1}'
)"
export GIT_COMMIT="img-${fingerprint:0:40}"
echo "deploy-gate: runtime image tag $GIT_COMMIT"

if ! command -v kubectl >/dev/null 2>&1; then
  echo "deploy-gate: no kubectl on PATH; deploying"
  finish 0
fi

live="$(
  kubectl -n "$namespace" get deployment "$deployment" \
    -o jsonpath='{.spec.template.spec.containers[0].image}' 2>/dev/null || true
)"
if [ -z "$live" ]; then
  echo "deploy-gate: cannot read $namespace/$deployment; deploying"
  finish 0
fi

if [ "${live##*:}" = "$GIT_COMMIT" ]; then
  echo "deploy-gate: live image is already $live — nothing to deploy"
  skip=1
  finish "$skip"
fi
echo "deploy-gate: live image $live -> tag $GIT_COMMIT"
finish 0
