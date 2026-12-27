#!/usr/bin/env bash
# Upload files to this project's GitLab generic package registry, each under
# its own basename, retrying a flaky registry.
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
for f in "$@"; do
  # The header comes from stdin: an argument would show the token in the shared
  # runner's process list.
  curl --fail --show-error --retry 8 --retry-delay 10 --retry-all-errors \
    --header @- --upload-file "$f" \
    "${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/${package}/${version}/$(basename "$f")" \
    <<<"JOB-TOKEN: ${CI_JOB_TOKEN:?}"
done
