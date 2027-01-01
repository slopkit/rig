#!/usr/bin/env bash
# The `pile` layer in a real session (tests/pile/session.mjs): a runtime from
# this checkout, its sandbox, OpenCode, and a small Pile and a scripted model on
# loopback. Nothing leaves the machine but what Nix fetches.
#
#   scripts/test-pile-layer.sh                the test, about a minute
#   scripts/test-pile-layer.sh --cost 5000    what a snapshot costs in a
#                                             repository with 5000 files
#
# Needs a dev shell (`devenv shell`: cargo, nix, bubblewrap, node, git). It
# builds `rig` and `rig-runtime` unless RIG_BIN and RIG_RUNTIME_BIN name
# binaries. PILE_KEEP=1 keeps the state directory. Not in CI: like
# scripts/test-e2e.sh it needs a host that can make sandboxes.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
export DO_NOT_TRACK=1

if [ -z "${RIG_BIN:-}" ] || [ -z "${RIG_RUNTIME_BIN:-}" ]; then
  cargo build --quiet --manifest-path runtime-rs/Cargo.toml -p rig-runtime
  cargo build --quiet --manifest-path rig-cli/Cargo.toml
  RIG_BIN="${CARGO_TARGET_DIR:-$root/rig-cli/target}/debug/rig"
  RIG_RUNTIME_BIN="${CARGO_TARGET_DIR:-$root/runtime-rs/target}/debug/rig-runtime"
fi
export RIG_BIN RIG_RUNTIME_BIN

work="$(mktemp -d)"
trap 'chmod -R u+rwx "$work"; rm -rf "$work"' EXIT
export PILE_AGENT="$work/pile-demo.rig"
RIG_DATA_DIR="$work/data" "$RIG_BIN" agent export pile-demo -o "$PILE_AGENT"
node tests/pile/session.mjs "$@"
