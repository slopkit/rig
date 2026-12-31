#!/usr/bin/env bash
#
# Measure the compile-time protocol in .slopkit/specs/toolchain-upgrade/SPEC.md
# for one Rust toolchain, and summarize several runs side by side. The protocol
# wants the same host for both toolchains, so run both here, one after the other:
#
#   scripts/measure-rust-toolchains.sh --toolchain pinned               > /tmp/pinned.tsv
#   scripts/measure-rust-toolchains.sh --toolchain nightly-2026-11-20   > /tmp/nightly.tsv
#   scripts/measure-rust-toolchains.sh --summarize /tmp/pinned.tsv /tmp/nightly.tsv
#
# `--toolchain pinned` reads the channel out of rust-toolchain.toml, so a
# measurement cannot be labelled with a release the repo does not pin. Any other
# channel is named the way rust-toolchain.toml names one (`1.101.0`,
# `nightly-<date>`), and `current-stable` is rust-overlay's `stable.latest`. All
# runs take the same rev-pinned flakes as scripts/build-*.sh, so only the
# compiler differs between them.
#
# Rows, per workspace: a cold and a warm `cargo build --release`, `cargo clippy
# --all-targets -- -D warnings`, and `cargo test --no-run` (the SPEC stops at the
# point tests start). Cold means a fresh empty CARGO_TARGET_DIR, warm means a
# primed one whose workspace sources are touched before each run; CARGO_HOME
# stays warm in both. `--rows all` adds the three cross builds CI ships, run
# through scripts/build-*.sh, and prints the binary metrics. Those only run for
# `--toolchain pinned`: the scripts are pinned to that release, so another
# toolchain's cross numbers come from a commit that pins it, measured with
# `--cross-only --scripts-dir <pre-change worktree>`.#
# Output is TSV on stdout — label, row, rep, seconds — so it tee's into a file.
# Everything else (cargo progress, the host header, metrics) goes to stderr.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
script="$root/scripts/$(basename "${BASH_SOURCE[0]}")"

# The flake refs live in the nix expression below, as literals, because
# scripts/check-rust-toolchain.sh greps them out of the files that pin a nix
# toolchain and fails when one is bumped out of step with
# scripts/lib/rust-toolchain.sh.

usage() {
  cat <<'EOF'
Measure a Rust toolchain against the SPEC compile-time protocol.

Usage:
  bash scripts/measure-rust-toolchains.sh --toolchain pinned|current-stable|CHANNEL [--rows host|all] [--reps N] [--label NAME]
  bash scripts/measure-rust-toolchains.sh --cross-only --scripts-dir DIR --label NAME
  bash scripts/measure-rust-toolchains.sh --summarize FILE.tsv [FILE.tsv ...]

  --toolchain    compiler to measure (required): pinned (rust-toolchain.toml),
                 current-stable (rust-overlay stable.latest), or a channel such
                 as 1.101.0 or nightly-2026-11-20
  --rows         host (default), or all for host plus the three cross builds
  --cross-only   run only the three cross builds, using the scripts in
                 --scripts-dir and whatever toolchain those scripts pick
  --scripts-dir  tree holding scripts/build-*.sh (default: this repo)
  --reps         runs per row (default 3, or $REPS)
  --label        TSV label; defaults to the channel measured
  --summarize    print n, median, min and max per label/row from TSV files

Cross rows run once each by default ($CROSS_REPS): a toolchain download plus a
full dependency build per run, and the spread is not the compiler's.
EOF
}

now_ms() {
  local ms
  ms="$(date +%s%3N 2>/dev/null || true)"
  case "$ms" in
    '' | *[!0-9]*) printf '%s000' "$(date +%s)" ;;
    *) printf '%s' "$ms" ;;
  esac
}

pinned_channel() {
  sed -nE 's/^channel = "([^"]+)"/\1/p' "$root/rust-toolchain.toml" | head -n1
}

# The rust-overlay attribute for a channel as rust-toolchain.toml spells it.
rust_attr_for() {
  case "$1" in
    current-stable) printf 'pkgs.rust-bin.stable.latest.default' ;;
    nightly-[0-9]*) printf 'pkgs.rust-bin.nightly."%s".default' "${1#nightly-}" ;;
    [0-9]*.[0-9]*.[0-9]*) printf 'pkgs.rust-bin.stable."%s".default' "$1" ;;
    *) return 1 ;;
  esac
}

# Touch every .rs file under a workspace so the recorded run recompiles the
# workspace crates while the dependency cache stays warm. Cargo compares mtimes,
# and git does not care about them. Skip `target/`: generated sources there are
# not the workspace, and touching them churns thousands of files.
touch_sources() {
  find "$1" -name '*.rs' -not -path '*/target/*' -exec touch {} +
}

emit() { # emit <row> <rep> <ms>
  printf '%s\t%s\t%s\t%d.%03d\n' "$label" "$1" "$2" "$(( $3 / 1000 ))" "$(( $3 % 1000 ))"
}

measure_row() { # measure_row <cold|warm> <row> <workdir> <command...>
  local mode="$1" row="$2" workdir="$3"
  shift 3
  local dir rep start end
  dir="$(mktemp -d)"
  export CARGO_TARGET_DIR="$dir"

  # A warm row records the rebuild, not the first compile: prime it unmeasured.
  if [[ "$mode" == warm ]]; then
    "$@" 1>&2
  fi

  for (( rep = 1; rep <= reps; rep++ )); do
    if [[ "$mode" == cold ]]; then
      rm -rf "$dir"
      mkdir -p "$dir"
    fi
    touch_sources "$workdir"
    start="$(now_ms)"
    "$@" 1>&2
    end="$(now_ms)"
    emit "$row" "$rep" "$(( end - start ))"
  done

  # The target dirs are throwaway; a cold build of this tree is gigabytes.
  rm -rf "$dir"
}

host_header() {
  printf 'toolchain: %s\n' "$(rustc -V 2>/dev/null || printf 'not on PATH')"
  printf 'cargo:     %s\n' "$(cargo -V 2>/dev/null || printf 'not on PATH')"
  printf 'host:      %s\n' "$(uname -a)"
  printf 'cpus:      %s\n' "$(nproc 2>/dev/null || printf 'unknown')"
  printf 'runner:    %s\n' "${CI_RUNNER_DESCRIPTION:-local}"
  printf 'tags:      %s\n' "${CI_RUNNER_TAGS:-none}"
  printf 'label:     %s\n' "$label"
  printf 'reps:      %s\n' "$reps"
  printf 'rows:      %s\n' "$rows"
}

measure_host_rows() {
  local ws manifest workspace_dir
  for ws in rig-cli runtime-rs; do
    manifest="$root/$ws/Cargo.toml"
    workspace_dir="$root/$ws"
    measure_row cold "build $ws release cold" "$workspace_dir" \
      cargo build --manifest-path "$manifest" --release
    measure_row warm "build $ws release warm" "$workspace_dir" \
      cargo build --manifest-path "$manifest" --release
    measure_row warm "clippy $ws" "$workspace_dir" \
      cargo clippy --manifest-path "$manifest" --all-targets -- -D warnings
    measure_row warm "test $ws" "$workspace_dir" \
      cargo test --manifest-path "$manifest" --no-run
  done
}

measure_cross_rows() {
  local scripts_dir="$1"
  local out="$scripts_dir/dist/measure"
  mkdir -p "$out"
  # Cold rows: the scripts use a persistent target cache, so a fresh one is the
  # number that compares across toolchains, and a cross build plus its toolchain
  # download is expensive enough that the job runs one pass per row.
  measure_row cold "cross rig-cli musl x86_64" "$scripts_dir/rig-cli" \
    bash "$scripts_dir/scripts/build-rig-musl.sh" x86_64-unknown-linux-musl "$out/rig-linux-x64"
  measure_row cold "cross runtime musl x86_64" "$scripts_dir/runtime-rs" \
    bash "$scripts_dir/scripts/build-runtime-musl.sh" x86_64-unknown-linux-musl "$out/rig-runtime-linux-x64"
  measure_row cold "cross rig-cli darwin arm64" "$scripts_dir/rig-cli" \
    bash "$scripts_dir/scripts/build-rig-darwin.sh" aarch64-apple-darwin "$out/rig-darwin-arm64"
  # Binary size and boot time for the freshly built CLI (stderr, not a TSV row).
  bash "$scripts_dir/scripts/rig-cli-metrics.sh" "$out/rig-linux-x64" 1>&2
}

summarize_rows() {
  local -a lines=() keys=() vals=() sorted=()
  local file line key k seen

  for file in "$@"; do
    if [[ ! -f "$file" ]]; then
      printf 'summarize: no such file: %s\n' "$file" >&2
      exit 1
    fi
    local label row rep secs
    while IFS=$'\t' read -r label row rep secs; do
      [[ -n "${secs:-}" ]] || continue
      lines+=("$label|$row|$secs")
    done < "$file"
  done

  if (( ${#lines[@]} == 0 )); then
    printf 'summarize: no rows found\n' >&2
    exit 1
  fi

  # Unique label/row keys, in the order they first appeared.
  for line in "${lines[@]}"; do
    key="${line%|*}"
    seen=0
    for k in "${keys[@]}"; do
      if [[ "$k" == "$key" ]]; then
        seen=1
        break
      fi
    done
    (( seen )) || keys+=("$key")
  done

  printf '%-24s %-28s %2s %10s %10s %10s\n' label row n median min max
  for key in "${keys[@]}"; do
    vals=()
    for line in "${lines[@]}"; do
      [[ "${line%|*}" == "$key" ]] || continue
      vals+=("${line##*|}")
    done
    mapfile -t sorted < <(printf '%s\n' "${vals[@]}" | sort -n)
    local n="${#sorted[@]}"
    # Lower middle for an even count; the SPEC asks for a median and a spread,
    # and three runs is the shape it describes.
    printf '%-24s %-28s %2d %10s %10s %10s\n' \
      "${key%%|*}" "${key##*|}" "$n" \
      "${sorted[$(( (n - 1) / 2 ))]}" "${sorted[0]}" "${sorted[$(( n - 1 ))]}"
  done
}

main() {
  local toolchain="" rows="host" label="" channel="" rust_attr="" scripts_dir="$root"
  local in_shell=0 do_summarize=0 cross_only=0
  local -a files=()
  # Host rows default to three runs, the shape the SPEC asks for. Cross rows are
  # one cold run each: a toolchain download plus a full dependency build per run,
  # and three of those buy a spread the compiler does not drive.
  reps="${REPS:-3}"
  cross_reps="${CROSS_REPS:-1}"

  while (( $# > 0 )); do
    case "$1" in
      --toolchain)
        toolchain="${2:-}"
        shift 2
        ;;
      --rows)
        rows="${2:-}"
        shift 2
        ;;
      --cross-only)
        cross_only=1
        shift
        ;;
      --scripts-dir)
        scripts_dir="${2:-}"
        shift 2
        ;;
      --label)
        label="${2:-}"
        shift 2
        ;;
      --reps)
        reps="${2:-}"
        shift 2
        ;;
      --in-shell)
        in_shell=1
        shift
        ;;
      --summarize)
        do_summarize=1
        shift
        files=("$@")
        break
        ;;
      -h | --help)
        usage
        return 0
        ;;
      *)
        printf 'unknown argument: %s\n\n' "$1" >&2
        usage >&2
        return 2
        ;;
    esac
  done

  if (( do_summarize )); then
    summarize_rows "${files[@]}"
    return 0
  fi

  case "$reps" in
    '' | *[!0-9]*)
      printf 'error: --reps must be a number, got: %s\n' "$reps" >&2
      return 2
      ;;
  esac

  # Cross-only rows run the build scripts straight, using whatever toolchain the
  # scripts in --scripts-dir pick (the pinned release of that tree). No nix shell of our own: the scripts open one each.
  if (( cross_only )); then
    if [[ ! -d "$scripts_dir" ]]; then
      printf 'error: --scripts-dir is not a directory: %s\n' "$scripts_dir" >&2
      return 2
    fi
    label="${label:-$scripts_dir}"
    reps="$cross_reps"
    host_header 1>&2
    measure_cross_rows "$scripts_dir"
    return 0
  fi

  case "$toolchain" in
    pinned)
      channel="$(pinned_channel)"
      if [[ -z "$channel" ]]; then
        printf 'error: rust-toolchain.toml pins no channel\n' >&2
        return 2
      fi
      ;;
    *) channel="$toolchain" ;;
  esac
  if ! rust_attr="$(rust_attr_for "$channel")"; then
    printf 'error: --toolchain must be pinned, current-stable, 1.x.y or nightly-<date>, got: %s\n\n' "$toolchain" >&2
    usage >&2
    return 2
  fi
  label="${label:-$channel}"

  case "$rows" in
    host | all) ;;
    *)
      printf 'error: --rows must be host or all\n' >&2
      return 2
      ;;
  esac

  case "$reps" in
    '' | *[!0-9]*)
      printf 'error: --reps must be a number, got: %s\n' "$reps" >&2
      return 2
      ;;
  esac

  # Re-enter inside the toolchain's nix shell, the same way the release scripts
  # do, unless we are already there.
  if (( ! in_shell )); then
    exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
      let
        overlay = import (builtins.getFlake "github:oxalica/rust-overlay/a1f0647af3cee99ebb5588c72b326ec46437bd9f");
        pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/d2f67949798825fe853f7c5d0492b8bf016d3f88") { overlays = [ overlay ]; };
      in [ '"$rust_attr"' pkgs.gcc pkgs.hyperfine ]
    ' -c bash "$script" --in-shell --toolchain "$toolchain" --label "$label" --rows "$rows" --reps "$reps"
  fi

  host_header 1>&2
  measure_host_rows

  if [[ "$rows" == all ]]; then
    if [[ "$channel" == "$(pinned_channel)" ]]; then
      measure_cross_rows "$root"
    else
      printf 'note: skipped the cross rows; scripts/build-*.sh pin %s.\n' "$(pinned_channel)" 1>&2
      printf 'note: measure %s cross rows from a commit that pins it:\n' "$channel" 1>&2
      printf 'note:   bash scripts/measure-rust-toolchains.sh --cross-only --scripts-dir <worktree> --label %s\n' "$channel" 1>&2
    fi
  fi

  printf 'summary: bash %s --summarize <files...>\n' "$script" 1>&2
}

main "$@"
