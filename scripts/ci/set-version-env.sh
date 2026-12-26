#!/usr/bin/env bash
# Write the release environment for the rest of the pipeline and print it.
# Run with bash: the job reads version.env through the dotenv artifact report.
#
# Reads: VERSION, CI_COMMIT_SHA. Writes: version.env.
set -euo pipefail
version="$(cat VERSION)"
printf 'RIG_RELEASE_VERSION=%s\n' "$version" > version.env
printf 'RIG_BUILD_DATE=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >> version.env
printf 'RIG_BUILD_SHA=%s\n' "$CI_COMMIT_SHA" >> version.env
cat version.env
