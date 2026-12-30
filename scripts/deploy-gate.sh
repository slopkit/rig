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
# The image tag is `GIT_COMMIT`, which the Push component uses for the image it
# builds and pushes (`ci/deploy.sh`: `$REGISTRY/$APP/$component:$COMMIT`).
#
# This script is a child process, so its own `export` cannot reach the deploy
# that follows. It writes the tag to `deploy-image.env` instead, and the deploy
# job sources that file through `scripts/ci/deploy-gate-env.sh`:
# `RIG_DEPLOY_SKIPPED` ends the job there, `GIT_COMMIT` is for the Push component. Without that source the image is tagged with the commit SHA,
# every push deploys, and the live tag can never equal the content-addressed one
# — so the skip below never fires and each pipeline restarts the runtime.
#
# A pipeline started by hand (Run pipeline) always deploys: that is how a changed
# CI variable reaches the running runtime.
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
    # `deploy` sources this file: the Push component tags the image with
    # `$GIT_COMMIT`, and the skip check compares the live tag against it.
    printf 'GIT_COMMIT=%s\n' "$GIT_COMMIT" >>"$env_file"
  fi
  printf 'deploy-gate: %s\n' "$(tr '\n' ' ' <"$env_file")"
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

# The app's own deploy key when the project has one.
if [ -n "${PUSH_DEPLOY_KUBECONFIG_SLOPKIT_RIG:-}" ]; then
  export KUBECONFIG="$PUSH_DEPLOY_KUBECONFIG_SLOPKIT_RIG"
fi

live="$(
  kubectl -n "$namespace" get deployment "$deployment" \
    -o jsonpath='{.spec.template.spec.containers[0].image}' 2>/dev/null || true
)"
if [ -z "$live" ]; then
  echo "deploy-gate: cannot read $namespace/$deployment; deploying"
  finish 0
fi

# Push deploys by digest: `<repository>:<tag>@sha256:<digest>`.
live_tag="${live%@*}"
live_tag="${live_tag##*:}"

if [ "$live_tag" = "$GIT_COMMIT" ] && [ "${CI_PIPELINE_SOURCE:-}" = web ]; then
  echo "deploy-gate: live image is already $live, but this pipeline was started by hand; deploying"
  finish 0
fi
if [ "$live_tag" = "$GIT_COMMIT" ]; then
  echo "deploy-gate: live image is already $live — nothing to deploy"
  skip=1
  finish "$skip"
fi
echo "deploy-gate: live image $live -> tag $GIT_COMMIT"
finish 0
