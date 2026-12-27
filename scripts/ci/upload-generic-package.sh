#!/usr/bin/env bash
# Upload files to this project's GitLab generic package registry, each under
# its own basename, retrying a flaky registry. Up to 5 files upload at a time:
# the registry takes seconds to answer even for a checksum, and a release sends
# 19 files. One failed file fails the call, after the others have finished.
#
#   upload-generic-package.sh <package> <version> <file>...
#
# Reads: CI_JOB_TOKEN, CI_API_V4_URL, CI_PROJECT_ID.
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "usage: upload-generic-package.sh <package> <version> <file>..." >&2
  exit 2
fi
package="$1"
version="$2"
shift 2
upload() {
  # The header comes from stdin: an argument would show the token in the shared
  # runner's process list.
  curl --fail --silent --show-error --retry 8 --retry-delay 10 --retry-all-errors \
    --header @- --upload-file "$1" \
    "${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/${package}/${version}/$(basename "$1")" \
    <<<"JOB-TOKEN: ${CI_JOB_TOKEN}"
  printf ' uploaded %s\n' "$1"
}
: "${CI_JOB_TOKEN:?}"

parallel=5
running=0
failed=0
for f in "$@"; do
  if [ "$running" -ge "$parallel" ]; then
    wait -n || failed=1
    running=$((running - 1))
  fi
  upload "$f" &
  running=$((running + 1))
done
while [ "$running" -gt 0 ]; do
  wait -n || failed=1
  running=$((running - 1))
done
exit "$failed"
