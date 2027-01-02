#!/usr/bin/env bash
# Sourced. Run the deploy gate, then load the content-addressed tag and skip
# flag it wrote to deploy-image.env into this job's environment. Exits 0, which
# ends the job, when the running image is already the right one:
#
#   . scripts/ci/deploy-gate-env.sh
#
# A child process cannot export into this shell, so the gate writes the
# content-addressed tag to `deploy-image.env` and we source it here. Without
# the source the Push component tags the image with the commit SHA, the live
# tag never equals the gate's fingerprint, and every push restarts the runtime.
#
# Reads: whatever scripts/deploy-gate.sh reads. Exports the variables from
# deploy-image.env (GIT_COMMIT, RIG_DEPLOY_SKIPPED, RIG_RUNTIME_IMAGE_TAG).
bash scripts/deploy-gate.sh
set -a
# shellcheck disable=SC1091
. ./deploy-image.env
set +a
echo "deploy-gate: image tag GIT_COMMIT=${GIT_COMMIT:-<commit>}"
# The Push component would build the image again: other layers, another digest,
# and so a restart although nothing changed.
if [ "${RIG_DEPLOY_SKIPPED:-0}" = 1 ]; then
  echo "deploy: the runtime image did not change; nothing to roll out"
  exit 0
fi
