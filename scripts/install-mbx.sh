#!/usr/bin/env bash
#
# Install the pinned mr boxington (`mbx`) Rust compilation cache.
#
# mbx keys every cached compiler action by the exact rustc that produced it, so
# CI and a dev shell only share entries when they run the same release: the
# version below is the pin, and it moves in one commit with the archives.
#
# The archives are static musl builds. A glibc release binary cannot start on
# NixOS (no /lib64/ld-linux), and the shell runners are NixOS. Copied from
# slopkit/rig scripts/install-mbx.sh; keep the pin in step with it.
#
# Usage: scripts/install-mbx.sh [install-dir]     (default ~/.local/bin)
set -euo pipefail

mbx_version="2.0.0"

# Where CI keeps the pinned client. A path of its own, keyed by version: other
# checkouts still install into ~/.local/bin (a branch that predates this pin
# rewrites that file in place), and sharing one executable made `exec` fail
# with ETXTBSY while another job was extracting over it.
if [ "${1:-}" = "--path" ]; then
  echo "${HOME}/.local/mbx-${mbx_version}"
  exit 0
fi

dest="${1:-${HOME}/.local/bin}"

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64 | Linux/amd64)
    arch="x86_64-unknown-linux-musl"
    sha256="4445aa0a35cb9e2eae79a7b825fc848838dba7fe23732699e6757087e1f99771"
    ;;
  Linux/aarch64 | Linux/arm64)
    arch="aarch64-unknown-linux-musl"
    sha256="d197fb10aaa51316b58be3f0f28f82c85fac68d9ccce50a53a6320d8a0c923da"
    ;;
  Darwin/arm64)
    arch="aarch64-apple-darwin"
    sha256="8076e599eff5e4aa4242267c1316b32bb3f60c86256955eade858d2afd97c639"
    ;;
  *)
    echo "mbx: no pinned release for $(uname -s)/$(uname -m)" >&2
    exit 1
    ;;
esac

if [ -x "$dest/mbx" ] && "$dest/mbx" --version 2>/dev/null | grep -qF "$mbx_version"; then
  echo "mbx $mbx_version: already at $dest/mbx"
  exit 0
fi

archive="mbx-${arch}.tar.gz"
url="https://github.com/jdx/mr-boxington/releases/download/v${mbx_version}/${archive}"
tmp="$(mktemp -d)"
staging=""
cleanup() {
  rm -rf "$tmp"
  [ -z "$staging" ] || rm -rf "$staging"
}
trap cleanup EXIT

echo "mbx $mbx_version: downloading $url"
curl -fsSL --retry 3 --retry-all-errors -o "$tmp/$archive" "$url"

if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/$archive" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$tmp/$archive" | awk '{print $1}')"
else
  echo "mbx: no sha256sum or shasum to verify the download" >&2
  exit 1
fi
if [ "$actual" != "$sha256" ]; then
  echo "mbx: $archive is $actual, expected $sha256" >&2
  exit 1
fi

# The shell runners carry only nix on PATH, without tar or gzip. Take the
# extractor from nixpkgs when the host has no tar, as .install_bun does.
if ! command -v tar >/dev/null 2>&1; then
  extractors="$(nix-build --no-out-link -E 'with import <nixpkgs> {}; symlinkJoin {
    name = "mbx-extract";
    paths = [ gnutar gzip ];
  }')"
  export PATH="$extractors/bin:$PATH"
fi

mkdir -p "$dest"
# Extract beside the destination and rename into place. `rename` replaces the
# directory entry atomically, so a job starting mbx never sees a half-written
# file; extracting over the destination itself is what produced ETXTBSY.
staging="$(mktemp -d "$dest/.mbx-extract.XXXXXX")"
tar -xzf "$tmp/$archive" -C "$staging" mbx
chmod 0755 "$staging/mbx"
mv -f "$staging/mbx" "$dest/mbx"
"$dest/mbx" --version

case ":${PATH}:" in
  *":${dest}:"*) ;;
  *) echo "mbx: add ${dest} to PATH to use it" ;;
esac
