#!/usr/bin/env bash
#
# Fail when the pinned stable Rust release drifts between the places that pick a
# compiler, when a place asks for an unpinned channel (`nightly`, `stable.latest`,
# a bare `stable`), or when a remote flake is unpinned or pinned to a different
# rev.
#
# Nix, YAML and TOML cannot read the release out of one shared file, so it is
# repeated there, and this script is the guard. The shell scripts that build a
# release binary can share one, and do: they read
# scripts/lib/rust-toolchain.sh, which is one of the places checked here. CI
# runs this as the `rust-toolchain-drift` job, before anything is compiled:
#
#   bash scripts/check-rust-toolchain.sh
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# The revs every file below has to carry. rust-overlay publishes one manifest
# per release, so the rev must be cut after the pinned release ships; bumping
# the release means bumping this rev in every file at once.
overlay_rev="a1f0647af3cee99ebb5588c72b326ec46437bd9f" # 2026-12-31
nixpkgs_rev="d2f67949798825fe853f7c5d0492b8bf016d3f88" # 2026-08-29

overlay_ref="github:oxalica/rust-overlay/$overlay_rev"
nixpkgs_ref="github:NixOS/nixpkgs/$nixpkgs_rev"

# Every place that names the compiler. A half-pinned tree, one release moved and
# the rest left behind, is exactly what this list exists to catch. The release
# scripts and the CI rust job (scripts/ci/rust-checks.sh) are not on it: they
# carry no pin of their own, they source scripts/lib/rust-toolchain.sh, so its
# single entry covers all of them.
places=(
  rust-toolchain.toml
  rig-cli/rust-toolchain.toml
  scripts/lib/rust-toolchain.sh
  devenv.nix
  layers/rust/default.nix
)

# Files whose remote flake references must be one of the two revs above. A branch
# name re-resolves on every run, so the toolchain and the cross linker can move
# under a build; a stale rev elsewhere leaves the toolchains disagreeing.
flake_files=(
  scripts/lib/rust-toolchain.sh
  scripts/measure-rust-toolchains.sh
  nix/rust-platform.nix
)

status=0
rows=()

for place in "${places[@]}"; do
  if [[ ! -f "$place" ]]; then
    printf 'FAIL %s: missing; it must pin the stable toolchain\n' "$place" >&2
    status=1
    continue
  fi

  # An unpinned channel re-resolves on every run.
  if grep -nE 'rust-bin\.(nightly|beta)|rust-bin\.stable\.latest|channel = "(stable|beta|nightly[^"]*)"' "$place" >&2; then
    printf 'FAIL %s: asks for an unpinned channel; pin the stable release\n' "$place" >&2
    status=1
  fi

  # Both spellings name the same release: `channel = "1.101.0"` in a toolchain
  # file and `rust-bin.stable."1.101.0"` in Nix.
  versions=()
  while IFS= read -r version; do
    [[ -n "$version" ]] && versions+=("$version")
  done < <(grep -oE 'channel = "[0-9]+\.[0-9]+\.[0-9]+"|rust-bin\.stable\."[0-9]+\.[0-9]+\.[0-9]+"' "$place" \
    | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | sort -u)

  case "${#versions[@]}" in
    0)
      printf 'FAIL %s: no stable release pin\n' "$place" >&2
      status=1
      ;;
    1)
      rows+=("$place|${versions[0]}")
      ;;
    *)
      printf 'FAIL %s: pins %d different releases (%s)\n' "$place" "${#versions[@]}" "${versions[*]}" >&2
      status=1
      ;;
  esac
done

canonical=""
if (( ${#rows[@]} > 0 )); then
  canonical="${rows[0]#*|}"
fi

for row in "${rows[@]}"; do
  place="${row%%|*}"
  version="${row##*|}"
  if [[ "$version" != "$canonical" ]]; then
    printf 'FAIL %s: %s; expected %s\n' "$place" "$version" "$canonical" >&2
    status=1
  fi
done

for file in "${flake_files[@]}"; do
  if [[ ! -f "$file" ]]; then
    printf 'FAIL %s: missing; it must pin its remote flakes\n' "$file" >&2
    status=1
    continue
  fi

  refs=()
  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    ref="${line#*\"}"
    ref="${ref%\"}"
    refs+=("$ref")
    if [[ "$ref" != "$overlay_ref" && "$ref" != "$nixpkgs_ref" ]]; then
      printf 'FAIL %s: remote flake must be %s or %s, got: %s\n' \
        "$file" "$overlay_ref" "$nixpkgs_ref" "$ref" >&2
      status=1
    fi
  done < <(grep -o 'builtins\.getFlake "github:[^"]*"' "$file" || true)

  found_overlay=0
  for ref in "${refs[@]}"; do
    if [[ "$ref" == "$overlay_ref" ]]; then
      found_overlay=1
      break
    fi
  done
  if (( ! found_overlay )); then
    printf 'FAIL %s: does not pin rust-overlay to %s\n' "$file" "$overlay_rev" >&2
    status=1
  fi
done

# The release scripts carry no pin of their own: each sources
# scripts/lib/rust-toolchain.sh and calls rust_shell. A script that stopped
# doing so and pinned a channel itself would leave a second source of truth with
# nothing watching it, so check the line instead of listing three more pins.
release_scripts=(
  scripts/build-rig-musl.sh
  scripts/build-runtime-musl.sh
  scripts/build-rig-darwin.sh
  scripts/ci/rust-checks.sh
)

for script in "${release_scripts[@]}"; do
  if [[ ! -f "$script" ]]; then
    printf 'FAIL %s: missing; it must source scripts/lib/rust-toolchain.sh\n' "$script" >&2
    status=1
    continue
  fi

  if ! grep -qF 'source "$root/scripts/lib/rust-toolchain.sh"' "$script"; then
    printf 'FAIL %s: does not source scripts/lib/rust-toolchain.sh\n' "$script" >&2
    status=1
  fi

  if grep -nE 'rust-bin|builtins\.getFlake' "$script" >&2; then
    printf 'FAIL %s: pins its own toolchain; source scripts/lib/rust-toolchain.sh\n' "$script" >&2
    status=1
  fi
done

# The guard has to be wired into CI, or it only runs when someone remembers.
if ! grep -q 'scripts/check-rust-toolchain.sh' .gitlab-ci.yml; then
  printf 'FAIL .gitlab-ci.yml: nothing runs scripts/check-rust-toolchain.sh\n' >&2
  status=1
fi

if (( status != 0 )); then
  printf '\nrust toolchain drift: FAILED\n' >&2
  exit 1
fi

printf 'pinned stable Rust: %s (%d places)\n' "$canonical" "${#rows[@]}"
for row in "${rows[@]}"; do
  printf '  %-32s %s\n' "${row%%|*}" "${row##*|}"
done
printf 'rev-pinned remote flakes: %s\n' "${flake_files[*]}"
printf '  rust-overlay %s, nixpkgs %s\n' "$overlay_rev" "$nixpkgs_rev"
printf 'rust toolchain drift: OK\n'
