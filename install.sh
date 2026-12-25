#!/usr/bin/env bash
# Install the latest Rig CLI into ~/.local/bin/rig.
# On Linux, also install nix-portable as ~/.local/bin/nix when none is present.
# Also install Autobahn as ~/.local/bin/autobahn, which `rig acp` syncs with.
# Usage: curl -fsSL https://rig.slopkit.dev/install.sh | bash
set -euo pipefail

# Published by slopkit/rig `publish-cli` as generic package files.
rig_cli_artifact() {
  local os="$1"
  local arch="$2"
  case "$os" in
    Linux)
      case "$arch" in
        x86_64|amd64) printf '%s\n' "rig-linux-x64" ;;
        aarch64|arm64) printf '%s\n' "rig-linux-arm64" ;;
        *)
          echo "rig: no Linux binary for ${arch}" >&2
          return 1
          ;;
      esac
      ;;
    Darwin)
      case "$arch" in
        arm64|aarch64) printf '%s\n' "rig-darwin-arm64" ;;
        x86_64) printf '%s\n' "rig-darwin-x64" ;;
        *)
          echo "rig: no macOS binary for ${arch}" >&2
          return 1
          ;;
      esac
      ;;
    *)
      echo "rig: unsupported OS ${os} (need Linux or macOS)" >&2
      return 1
      ;;
  esac
}

# DavHau nix-portable (virtual /nix). Linux only — macOS still needs a real /nix.
NIX_PORTABLE_VERSION="v012"
rig_nix_download_url() {
  local os="$1"
  local arch="$2"
  local asset=""
  case "$os" in
    Linux)
      case "$arch" in
        x86_64|amd64) asset="nix-portable-x86_64" ;;
        aarch64|arm64) asset="nix-portable-aarch64" ;;
        *)
          echo "rig: no portable Nix for Linux ${arch}" >&2
          return 1
          ;;
      esac
      ;;
    *)
      echo "rig: no portable Nix for ${os} (need Linux x86_64 or aarch64)" >&2
      return 1
      ;;
  esac
  printf '%s\n' "https://github.com/DavHau/nix-portable/releases/download/${NIX_PORTABLE_VERSION}/${asset}"
}

# ELF or a shebang script (nix-portable is a self-extracting #!/bin/sh).
rig_linux_exec_ok() {
  local magic="$1"
  case "$magic" in
    7f454c46) return 0 ;;
    2321*) return 0 ;;
    *) return 1 ;;
  esac
}

# 0 = download a bundled nix; 1 = already have one.
rig_want_nix() {
  local dest="$1"
  if command -v nix >/dev/null 2>&1; then
    return 1
  fi
  if [ -e "$dest" ]; then
    return 1
  fi
  return 0
}

# nix-portable ships a static bwrap; link it when the host has none.
# Pass the nix-portable binary (not a system nix) so --version extracts bwrap.
rig_link_nix_portable_bwrap() {
  local nix_bin="$1"
  local dest="${2:-$HOME/.local/bin/bwrap}"
  if type -P bwrap >/dev/null 2>&1; then
    return 0
  fi
  if [ -e "$dest" ]; then
    return 0
  fi
  # First nix-portable invocation extracts the static bwrap it ships.
  "$nix_bin" --version >/dev/null 2>&1 || true
  local bundled="${NP_LOCATION:-$HOME}/.nix-portable/bin/bwrap"
  if [ -x "$bundled" ]; then
    mkdir -p "$(dirname "$dest")"
    ln -sfn "$bundled" "$dest"
    echo "rig: linked ${dest} (nix-portable bwrap)"
  fi
}

# When the host already has nix, we still may need nix-portable's bwrap.
# Keep that binary under share/ so it never replaces system nix.
rig_portable_sidecar() {
  printf '%s\n' "${RIG_NIX_PORTABLE:-$HOME/.local/share/rig/nix-portable}"
}

# Ubuntu 24.04+ AppArmor blocks unprivileged user namespaces unless this is 0.
rig_warn_apparmor_bwrap() {
  local f="${1:-/proc/sys/kernel/apparmor_restrict_unprivileged_userns}"
  if [ ! -r "$f" ]; then
    return 0
  fi
  if [ "$(cat "$f")" != 1 ]; then
    return 0
  fi
  echo "rig: AppArmor blocks unprivileged bwrap (Ubuntu 24.04+)."
  echo "     Sessions need: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0"
}

# The released Linux CLI is a static musl binary and runs on NixOS as is, so
# rig_wrap_fhs_if_needed returns before calling this. It is a fallback for a
# dynamically linked glibc binary (FHS loader path; NixOS has no /lib64/ld-linux).
rig_glibc_ldso() {
  local so f
  case "$(uname -m)" in
    x86_64 | amd64) so="ld-linux-x86-64.so.2" ;;
    aarch64 | arm64) so="ld-linux-aarch64.so.1" ;;
    *) return 1 ;;
  esac
  for f in "/lib64/${so}" "/lib/${so}" "/usr/lib64/${so}" "/usr/lib/${so}"; do
    if [ -x "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  for f in /nix/store/*-glibc-*/lib/"$so"; do
    if [ -x "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  return 1
}

rig_wrap_fhs_if_needed() {
  local dest="$1"
  local real ldso lib
  if [ ! -e "$dest" ]; then
    return 0
  fi
  if [ ! -e /run/current-system ] && [ ! -e /etc/NIXOS ]; then
    return 0
  fi
  if "$dest" version >/dev/null 2>&1; then
    return 0
  fi
  if ! ldso="$(rig_glibc_ldso)"; then
    echo "rig: NixOS cannot run the FHS ${dest} (no glibc loader in the store)" >&2
    return 1
  fi
  lib="$(dirname "$ldso")"
  local cxx
  for cxx in /nix/store/*-gcc-*-lib/lib/libstdc++.so.6; do
    [ -e "$cxx" ] || continue
    if [ "$(od -An -j4 -N1 -tu1 "$cxx" | tr -d ' ')" = 2 ]; then
      lib="${lib}:$(dirname "$cxx")"
      break
    fi
  done
  real="${dest}.fhs"
  mv -f "$dest" "$real"
  # ld-linux --library-path replaces $ORIGIN, so DuckDB's libduckdb.so
  # next to duckdb.node in the sidecar runtime is invisible unless listed.
  lib="${lib}:${real}.runtime:${dest}.runtime"
  cat >"$dest" <<EOF
#!/usr/bin/env bash
export RIG_CLI_WRAPPER=$(printf '%q' "$dest")
export LD_LIBRARY_PATH=$(printf '%q' "$lib")\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}
exec $(printf '%q' "$ldso") --library-path $(printf '%q' "$lib") $(printf '%q' "$real") "\$@"
EOF
  chmod 0755 "$dest"
  echo "rig: wrapped ${dest} with ${ldso}"
}

# Autobahn syncs a remote session's files with the editor's project
# (`rig acp`). Pinned to the release slopkit/autobahn packages; upstream ships
# static binaries for every host rig supports, checked against these hashes.
AUTOBAHN_VERSION="1.0.2"
rig_autobahn_asset() {
  local os="$1"
  local arch="$2"
  case "${os}/${arch}" in
    Linux/x86_64 | Linux/amd64) printf '%s\n' "autobahn-linux-x86_64" ;;
    Linux/aarch64 | Linux/arm64) printf '%s\n' "autobahn-linux-aarch64" ;;
    Darwin/arm64 | Darwin/aarch64) printf '%s\n' "autobahn-darwin-aarch64" ;;
    Darwin/x86_64) printf '%s\n' "autobahn-darwin-x86_64" ;;
    *) return 1 ;;
  esac
}

rig_autobahn_sha256() {
  case "$1" in
    autobahn-linux-x86_64) printf '%s\n' "b1b3c8415fbb699516460d31fba67eb4fdef4d1c364742517272bf317c8fa51a" ;;
    autobahn-linux-aarch64) printf '%s\n' "f037021667a1e9635aab5465def877fecdcac735cf3f1a9875d721470753857d" ;;
    autobahn-darwin-aarch64) printf '%s\n' "457c62881d4ec06849b52b634b39af3baa109a5258f046d135d10a910d194a4b" ;;
    autobahn-darwin-x86_64) printf '%s\n' "68ceabfe3025537e15a67a4047e31aa15c8532d4ca5ce0016aa8afa3f10851d7" ;;
    *) return 1 ;;
  esac
}

rig_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

# 0 = install Autobahn at $1; 1 = keep what is there. One elsewhere on PATH is
# the user's own; ours is replaced only when it is not the pinned version.
rig_want_autobahn() {
  local dest="$1"
  local found
  found="$(type -P autobahn 2>/dev/null || true)"
  if [ -n "$found" ] && [ "$found" != "$dest" ]; then
    return 1
  fi
  if [ -x "$dest" ] && "$dest" --version 2>/dev/null | grep -q "^autobahn ${AUTOBAHN_VERSION} "; then
    return 1
  fi
  return 0
}

if [ "${RIG_INSTALL_SOURCED:-}" = 1 ]; then
  return 0
fi

GITLAB_HOST="${RIG_GITLAB_HOST:-gitlab.techtailors.net}"
PROJECT="${RIG_GITLAB_PROJECT:-slopkit%2Frig}"
VERSION="${RIG_VERSION:-latest}"
DEST="${RIG_BIN:-$HOME/.local/bin/rig}"
NIX_DEST="${RIG_NIX_BIN:-$HOME/.local/bin/nix}"
FILE="$(rig_cli_artifact "$(uname -s)" "$(uname -m)")"

export PATH="${HOME}/.local/bin:/run/current-system/sw/bin:${PATH}"

if ! command -v curl >/dev/null 2>&1; then
  echo "rig: curl is required" >&2
  exit 1
fi

dir="$(dirname "$DEST")"
mkdir -p "$dir"

curl_flags=(-fL --retry 5 --retry-delay 2)
if [ -t 2 ]; then
  curl_flags+=(--progress-bar)
else
  curl_flags+=(-sS)
fi

download_url() {
  local url="$1"
  local dest="$2"
  local label="$3"
  local tmp
  tmp="$(mktemp)"
  echo "rig: downloading ${label}"
  curl "${curl_flags[@]}" -o "$tmp" "$url"

  local magic
  magic="$(od -An -N4 -tx1 "$tmp" | tr -d ' \n')"
  local os
  os="$(uname -s)"
  case "$os" in
    Linux)
      if ! rig_linux_exec_ok "$magic"; then
        echo "rig: download was not an ELF or shebang executable" >&2
        rm -f "$tmp"
        exit 1
      fi
      ;;
    Darwin)
      case "$magic" in
        cffaedfe|feedfacf|cafebabe) ;;
        *)
          echo "rig: download was not a Mach-O binary" >&2
          rm -f "$tmp"
          exit 1
          ;;
      esac
      ;;
  esac

  chmod 0755 "$tmp"
  mv "$tmp" "$dest"
}

download_package_file() {
  local file="$1"
  local dest="$2"
  download_url \
    "https://${GITLAB_HOST}/api/v4/projects/${PROJECT}/packages/generic/rig/${VERSION}/${file}" \
    "$dest" \
    "${file} ${VERSION} from ${GITLAB_HOST}"
}

download_package_file "$FILE" "$DEST"
echo "rig: installed ${DEST} (${FILE})"
rig_wrap_fhs_if_needed "$DEST"

if ! rig_want_nix "$NIX_DEST"; then
  if command -v nix >/dev/null 2>&1; then
    echo "rig: nix already on PATH ($(command -v nix)); skipping"
  else
    echo "rig: nix already at ${NIX_DEST}; skipping"
  fi
elif NIX_URL="$(rig_nix_download_url "$(uname -s)" "$(uname -m)" 2>/dev/null)"; then
  mkdir -p "$(dirname "$NIX_DEST")"
  download_url "$NIX_URL" "$NIX_DEST" "nix-portable ${NIX_PORTABLE_VERSION}"
  ln -sfn "$(basename "$NIX_DEST")" "$(dirname "$NIX_DEST")/nix-store"
  ln -sfn "$(basename "$NIX_DEST")" "$(dirname "$NIX_DEST")/nix-build"
  echo "rig: installed ${NIX_DEST} (nix-portable ${NIX_PORTABLE_VERSION})"
else
  echo "rig: no portable Nix for this host — install Nix to pull images" >&2
fi

# bwrap comes from the host or from nix-portable's bundled static binary —
# never from nixpkgs / the host package manager.
if ! type -P bwrap >/dev/null 2>&1; then
  np=""
  if [ -x "$NIX_DEST" ]; then
    np="$NIX_DEST"
  else
    sidecar="$(rig_portable_sidecar)"
    if [ ! -x "$sidecar" ]; then
      if NIX_URL="$(rig_nix_download_url "$(uname -s)" "$(uname -m)" 2>/dev/null)"; then
        mkdir -p "$(dirname "$sidecar")"
        download_url "$NIX_URL" "$sidecar" "nix-portable ${NIX_PORTABLE_VERSION} (bwrap)"
      fi
    fi
    if [ -x "$sidecar" ]; then
      np="$sidecar"
    fi
  fi
  if [ -n "${np:-}" ]; then
    rig_link_nix_portable_bwrap "$np"
  fi
fi
rig_warn_apparmor_bwrap

# Rig is installed by now, so a failed Autobahn download only warns: sessions
# work without it, they just do not sync files back.
AUTOBAHN_DEST="${RIG_AUTOBAHN_BIN:-$HOME/.local/bin/autobahn}"
if ! rig_want_autobahn "$AUTOBAHN_DEST"; then
  echo "rig: autobahn already at $(type -P autobahn 2>/dev/null || printf '%s' "$AUTOBAHN_DEST"); skipping"
elif ! AUTOBAHN_FILE="$(rig_autobahn_asset "$(uname -s)" "$(uname -m)")"; then
  echo "rig: no Autobahn binary for this host; remote sessions will not sync files" >&2
else
  mkdir -p "$(dirname "$AUTOBAHN_DEST")"
  part="${AUTOBAHN_DEST}.part"
  if ! (download_url \
    "https://github.com/fny/autobahn/releases/download/v${AUTOBAHN_VERSION}/${AUTOBAHN_FILE}" \
    "$part" "autobahn ${AUTOBAHN_VERSION}"); then
    rm -f "$part"
    echo "rig: could not download Autobahn; remote sessions will not sync files" >&2
  elif [ "$(rig_sha256 "$part")" != "$(rig_autobahn_sha256 "$AUTOBAHN_FILE")" ]; then
    rm -f "$part"
    echo "rig: Autobahn download did not match its pinned hash; not installed" >&2
  else
    mv -f "$part" "$AUTOBAHN_DEST"
    echo "rig: installed ${AUTOBAHN_DEST} (autobahn ${AUTOBAHN_VERSION})"
  fi
fi

case ":${PATH}:" in
  *":${dir}:"*) ;;
  *)
    echo "rig: ${dir} is not on PATH. Add this to your shell rc:" >&2
    echo "  export PATH=\"${dir}:\$PATH\"" >&2
    ;;
esac
