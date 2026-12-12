#!/usr/bin/env bash
# Sourced. Point mr boxington (`mbx`) at the shared Rust compile cache:
#
#   . scripts/ci/mbx-env.sh <namespace>
#
# A protected branch has this project's MBX_CACHE_WRITE_TOKEN and writes; a
# merge request inherits the read-only `slopkit` group MBX_CACHE_TOKEN. A
# pipeline with neither (a fork) builds with the local cache only.
#
# Reads: MBX_CACHE_WRITE_TOKEN, MBX_CACHE_TOKEN. Exports MBX_REMOTE_*,
# MBX_HTTP_*.
#
# Cache server: omega (`mbx-cache.techtailors.net`, nix-configs
# kubenix/services/mbx-cache.nix). Install the client first with
# scripts/install-mbx.sh.
_mbx_namespace="${1:?usage: . mbx-env.sh <namespace>}"
if [ -n "${MBX_CACHE_WRITE_TOKEN:-}" ]; then
  export MBX_REMOTE_TOKEN="$MBX_CACHE_WRITE_TOKEN"
  export MBX_REMOTE_MODE="read-write"
elif [ -n "${MBX_CACHE_TOKEN:-}" ]; then
  export MBX_REMOTE_TOKEN="$MBX_CACHE_TOKEN"
  export MBX_REMOTE_MODE="read-only"
fi
if [ -n "${MBX_REMOTE_TOKEN:-}" ]; then
  export MBX_REMOTE_URL="https://mbx-cache.techtailors.net"
  export MBX_REMOTE_NAMESPACE="$_mbx_namespace"
  # A compiler-cache blob runs to 62 MB and the runner is busy compiling while
  # it uploads, so the default 30 s attempt timeout aborts uploads the server
  # would have finished, and one such abort spends the whole default
  # write-stall budget, so every later blob in the job skips the remote. Give
  # an attempt 120 s. The budget is five attempts, not one: with budget ==
  # timeout a single 503 or stalled upload (the cache's database pool is
  # sometimes busy) disabled publishing for the whole job, so nothing the job
  # compiled reached the next one.
  export MBX_HTTP_TIMEOUT=120
  export MBX_HTTP_WRITE_STALL_BUDGET=600
  echo "mbx: remote cache $MBX_REMOTE_URL ($MBX_REMOTE_MODE, $MBX_REMOTE_NAMESPACE)"
else
  echo "mbx: no cache token in this pipeline; local cache only"
fi
unset _mbx_namespace
