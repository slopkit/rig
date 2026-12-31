#!/usr/bin/env bash
# Cargo's runner for Linux test binaries (`.cargo/config.toml`): gives each one
# an in-memory TMPDIR and removes it afterwards.
#
# Tests build stores, workspaces and databases in temp dirs. On disk, whatever
# a test missed stayed in /tmp: directories nobody dropped, read-only store
# paths that `TempDir` cannot remove, everything a killed run had open. Those
# filled a CI host's disk. Here the whole directory goes when the binary exits,
# and the next run removes those of runs that were killed.
#
# `cargo run` goes through the runner too and is passed straight on. A TMPDIR
# that is already in memory (scripts/ci/rust-checks.sh) is kept as the parent.
#
# Usage: scripts/test-runner.sh <binary> [args...]
set -euo pipefail

# Cargo puts a test binary in `build/<crate>/<hash>/out/` since 1.100, and in
# `deps/` before that. `cargo run` starts `<profile>/<name>`.
case "$1" in
*/deps/* | */build/*/*/out/*) ;;
*) exec "$@" ;;
esac

parent="${TMPDIR:-/tmp}"
if [[ "$(stat -f -c %T "$parent" 2>/dev/null)" != tmpfs && -d /dev/shm && -w /dev/shm ]]; then
  parent=/dev/shm
fi
root="$parent/rig-test-$(id -u)"
mkdir -p "$root"
chmod 700 "$root"

remove_tree() {
  # Store paths are read-only: make every directory writable first.
  chmod -R u+rwx "$1" 2>/dev/null || true
  rm -rf "$1"
}
for stale in "$root"/*; do
  if [[ -d "$stale" && ! -d "/proc/${stale##*/}" ]]; then
    remove_tree "$stale"
  fi
done

dir="$root/$$"
mkdir -m 700 "$dir"
trap 'remove_tree "$dir"' EXIT
# Pass a stop on and wait for the binary, so nothing writes during the removal.
# stdin is named because bash gives a background command /dev/null.
TMPDIR="$dir" "$@" <&0 &
child=$!
trap 'kill -TERM "$child" 2>/dev/null || true' TERM INT HUP
status=0
wait "$child" || status=$?
while kill -0 "$child" 2>/dev/null; do
  status=0
  wait "$child" || status=$?
done
exit "$status"
