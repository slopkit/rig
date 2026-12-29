#!/usr/bin/env bash
# Lint (clippy, rustfmt) and test the rig-cli and runtime-rs crates, and the one
# the pile layer brings, with the pinned Rust toolchain. The release binaries are
# built by the build-* scripts; this only compiles for lints and tests.
#
# The toolchain and its rev-pinned flakes come from scripts/lib/rust-toolchain.sh
# (scripts/check-rust-toolchain.sh keeps them honest). Needs `mbx` on PATH
# (scripts/install-mbx.sh) and, in CI, the env scripts/ci/mbx-env.sh sets.
# The cargo target dir is per job (CARGO_TARGET_DIR); the registry is shared.
#
# The job gets a TMPDIR of its own, in memory where the host has /dev/shm, and
# removes it when it ends. scripts/test-runner.sh gives each test binary a
# directory inside it and removes that; this covers a job that is killed, whose
# leftovers used to fill the runner's /tmp. `--clean` (the job's after_script,
# which runs on a timeout or cancel too) removes this job's; every run removes
# ones older than six hours, which a killed runner left.
#
# Reads: HOME, CARGO_TARGET_DIR, CI_JOB_ID.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
export CARGO_HOME="$HOME/.cache/rig-cargo/home"

tmp_base=/tmp
if [[ -d /dev/shm && -w /dev/shm ]]; then
  tmp_base=/dev/shm
fi
tmp_root="$tmp_base/rig-test-tmp-$(id -u)"
job_tmp="$tmp_root/${CI_JOB_ID:-local-$$}"
remove_tree() {
  # Store paths are read-only: make every directory writable first.
  chmod -R u+rwx "$1" 2>/dev/null || true
  rm -rf "$1"
}
if [[ "${1:-}" == "--clean" ]]; then
  remove_tree "$job_tmp"
  exit 0
fi
mkdir -p "$tmp_root"
chmod 700 "$tmp_root"
while IFS= read -r -d '' stale; do
  remove_tree "$stale"
done < <(find "$tmp_root" -mindepth 1 -maxdepth 1 -mmin +360 -print0)
mkdir -p "$job_tmp"
export TMPDIR="$job_tmp"
trap 'remove_tree "$job_tmp"' EXIT

# shellcheck disable=SC1091
source "$root/scripts/lib/rust-toolchain.sh"
# The command is for the inner shell: nothing in it expands here.
# shellcheck disable=SC2016
# A subshell: rust_shell execs nix, which would drop the EXIT trap.
(rust_shell "" "pkgs.gcc pkgs.bun" bash -c '
  set -euo pipefail
  rustc -V
  cargo -V
  mbx --version
  cargo clippy -V
  cargo fmt --version
  # Every lint verdict lands before either test build, so a rig-cli lint
  # failure cannot hide whether runtime-rs compiles (job 74974). `mbx` wraps
  # clippy and test with the same cache the release builds use.
  for manifest in rig-cli/Cargo.toml runtime-rs/Cargo.toml layers/pile/session/Cargo.toml; do
    echo "lint: $manifest"
    mbx clippy --manifest-path "$manifest" --all-targets -- -D warnings
    cargo fmt --manifest-path "$manifest" --all -- --check
  done
  # A branch that writes the shared cache would upload every linked test binary
  # (300-570 MB each) to a server that cannot take them: the uploads time out,
  # nothing is published, and the job waits about eight minutes for them. Leave
  # test binaries out of the cache there. What a test build compiles is still
  # published, and proc macros were cached by the lint step above.
  if [ "${MBX_REMOTE_MODE:-}" = read-write ]; then export MBX_CACHE_LINKS=0; fi
  for manifest in rig-cli/Cargo.toml runtime-rs/Cargo.toml layers/pile/session/Cargo.toml; do
    echo "test: $manifest"
    mbx test --manifest-path "$manifest"
  done
')
