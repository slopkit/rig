#!/usr/bin/env bash
#
# Fail when the pinned Rust nightly date drifts between the places that pick a
# compiler, or when a build script leaves a remote flake unpinned.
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

# Every place that names the compiler. A half-pinned tree — one date moved, the
# rest left behind — is exactly what this list exists to catch.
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

# Files whose remote flake references must carry a rev. A branch name re-resolves
# on every run, so the toolchain and the cross linker can move under a build.
flake_files=(
  .gitlab-ci.yml
  scripts/build-rig-musl.sh
  scripts/build-runtime-musl.sh
  scripts/build-rig-darwin.sh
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

  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    ref="${line#*\"}"
    ref="${ref%\"}"
    if [[ ! "$ref" =~ /[0-9a-f]{40}$ ]]; then
      printf 'FAIL %s: remote flake is not pinned to a rev: %s\n' "$file" "$ref" >&2
      status=1
    fi
  done < <(grep -o 'builtins\.getFlake "github:[^"]*"' "$file" || true)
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

printf 'pinned Rust nightly: %s (%d places)\n' "$canonical" "${#rows[@]}"
for row in "${rows[@]}"; do
  printf '  %-32s %s\n' "${row%%|*}" "${row##*|}"
done
printf 'rev-pinned remote flakes: %s\n' "${flake_files[*]}"
printf 'rust toolchain drift: OK\n'
