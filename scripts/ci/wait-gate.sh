#!/usr/bin/env bash
# Sourced. Exit the job cleanly when the deploy gate decided the runtime image
# did not change, so the Push component's wait step is skipped:
#
#   . scripts/ci/wait-gate.sh
#
# Reads: RIG_DEPLOY_SKIPPED. Exits 0 on the skip path; otherwise returns.
if [ "${RIG_DEPLOY_SKIPPED:-0}" = "1" ]; then
  echo "wait: the runtime image did not change; nothing to roll out"
  exit 0
fi
