#!/usr/bin/env bash
#
# Fail when the pinned Rust nightly date drifts between the places that pick a
# compiler, when a remote flake is unpinned or pinned to a different rev, or when
# the pinned rust-overlay rev is older than the pinned date.
#
# Nightly is published every day, so a pin has to be a date, and Nix, YAML and
# TOML cannot read the date out of one shared file. It is repeated instead, and
# this script is the guard. CI runs it as the `rust-toolchain-drift` job, before
# anything is compiled:
#
#   bash scripts/check-rust-toolchain.sh
#
# See docs/superpowers/research/2026-10-09-rust-nightly-toolchain-pin.md.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# The revs every file below has to carry, and the day each was cut. Bumping one
# means bumping every file at once, which is the point: rust-overlay publishes
# one manifest per nightly (`manifests/nightly/<year>/<date>.nix`), so a rev cut
# before the pinned date cannot resolve it, and that failure shows up as a
# missing attribute in the middle of an unrelated build. The ordering check below
# is what catches a date moved past the rev.
overlay_rev="4ca2963243427cb86bd6b4d9ca6010db0162a619" # 2026-10-09
overlay_cut="2026-10-09"
nixpkgs_rev="d2f67949798825fe853f7c5d0492b8bf016d3f88" # 2026-08-29

overlay_ref="github:oxalica/rust-overlay/$overlay_rev"
nixpkgs_ref="github:NixOS/nixpkgs/$nixpkgs_rev"

# Every place that names the compiler. A half-pinned tree, one date moved and the
# rest left behind, is exactly what this list exists to catch.
places=(
  rust-toolchain.toml
  rig-cli/rust-toolchain.toml
  .gitlab-ci.yml
  scripts/build-rig-musl.sh
  scripts/build-runtime-musl.sh
  scripts/build-rig-darwin.sh
  devenv.nix
  layers/rust/default.nix
)

# Files whose remote flake references must be one of the two revs above. A branch
# name re-resolves on every run, so the toolchain and the cross linker can move
# under a build; a stale rev elsewhere leaves the toolchains disagreeing, which is
# what the date check is meant to prevent.
flake_files=(
  .gitlab-ci.yml
  scripts/build-rig-musl.sh
  scripts/build-runtime-musl.sh
  scripts/build-rig-darwin.sh
  scripts/measure-rust-toolchains.sh
)

status=0
rows=()
dup=0
seen_date=""

for place in "${places[@]}"; do
  if [[ ! -f "$place" ]]; then
    printf 'FAIL %s: missing; it must pin the nightly toolchain\n' "$place" >&2
    status=1
    continue
  fi

  dates=()
  # Both spellings name the same channel: `nightly-2026-10-08` in a toolchain
  # file and `rust-bin.nightly."2026-10-08"` in Nix.
  while IFS= read -r match; do
    [[ -n "$match" ]] || continue
    date="${match//[^0-9-]/}" # drop 'nightly', '.', '"'
    date="${date#-}"          # drop the separator
    dup=0
    for seen_date in "${dates[@]}"; do
      if [[ "$seen_date" == "nightly-$date" ]]; then
        dup=1
        break
      fi
    done
    if (( ! dup )); then
      dates+=("nightly-$date")
    fi
  done < <(grep -oE 'nightly[-.]["]?[0-9]{4}-[0-9]{2}-[0-9]{2}' "$place" | sort -u)

  case "${#dates[@]}" in
    0)
      printf 'FAIL %s: no nightly-<date> pin\n' "$place" >&2
      status=1
      ;;
    1)
      rows+=("$place|${dates[0]}")
      ;;
    *)
      printf 'FAIL %s: pins %d different dates (%s)\n' "$place" "${#dates[@]}" "${dates[*]}" >&2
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
  date="${row##*|}"
  if [[ "$date" != "$canonical" ]]; then
    printf 'FAIL %s: %s; expected %s\n' "$place" "$date" "$canonical" >&2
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

# rust-overlay has to be at least as new as the date it is asked for.
if [[ -n "$canonical" && "$overlay_cut" < "${canonical#nightly-}" ]]; then
  printf 'FAIL rust-overlay is cut %s, before the pinned %s: bump overlay_rev and overlay_cut\n' \
    "$overlay_cut" "$canonical" >&2
  status=1
fi

# The guard has to be wired into CI, or it only runs when someone remembers.
if ! grep -q 'scripts/check-rust-toolchain.sh' .gitlab-ci.yml; then
  printf 'FAIL .gitlab-ci.yml: nothing runs scripts/check-rust-toolchain.sh\n' >&2
  status=1
fi

if (( status != 0 )); then
  printf '\nrust toolchain drift: FAILED\n' >&2
  exit 1
fi

printf 'pinned Rust nightly: %s (%d places)\n' "$canonical" "${#rows[@]}"
for row in "${rows[@]}"; do
  printf '  %-32s %s\n' "${row%%|*}" "${row##*|}"
done
printf 'rev-pinned remote flakes: %s\n' "${flake_files[*]}"
printf '  rust-overlay %s (cut %s), nixpkgs %s\n' "$overlay_rev" "$overlay_cut" "$nixpkgs_rev"
printf 'rust toolchain drift: OK\n'
