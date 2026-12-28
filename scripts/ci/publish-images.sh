#!/usr/bin/env bash
# Publish every kitCatalog layer and agent to the catalog repository, with the
# moving `latest` tag and the commit SHA. Run with bash: the job ends here.
#
# Reads: AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY, CI_COMMIT_SHORT_SHA.
# Expects dist/rig-linux-x64 from build-linux-x64.
set -euo pipefail
# rig reads the AWS_* CI variables from the environment (`env` provider),
# falling back to the keyring when they are absent.
: "${AWS_ACCESS_KEY_ID:?set AWS_ACCESS_KEY_ID in CI variables}"
: "${AWS_SECRET_ACCESS_KEY:?set AWS_SECRET_ACCESS_KEY in CI variables}"
chmod +x dist/rig-linux-x64
dist/rig-linux-x64 publish --all https://repo.slopkit.dev --tag latest --tag "$CI_COMMIT_SHORT_SHA"
