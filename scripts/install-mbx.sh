#!/usr/bin/env bash
#
# Install the pinned mr boxington (`mbx`) Rust compilation cache.
#
# mbx keys every cached compiler action by the exact rustc that produced it, so
# CI and a dev shell only share entries when they run the same release: the
# version below is the pin, and it moves in one commit with the archives.
#
# The archives are static musl builds. A glibc release binary cannot start on
# NixOS (no /lib64/ld-linux), and the shell runners are NixOS.
#
# Usage: scripts/install-mbx.sh [install-dir]     (default ~/.local/bin)
set -euo pipefail

mbx_version="1.30.0"
dest="${1:-${HOME}/.local/bin}"

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64 | Linux/amd64)
    arch="x86_64-unknown-linux-musl"
    sha256="b523a9324d50fd434e355fc7a5af5f7155d62854dd6a5a74173d52655f168d45"
    ;;
  Linux/aarch64 | Linux/arm64)
    arch="aarch64-unknown-linux-musl"
    sha256="900844b980f9e3daf778d38a19046281cc35e07108a9c821befef6130846df1f"
    ;;
  Darwin/arm64)
    arch="aarch64-apple-darwin"
    sha256="d5b957216c8b61c2df91c9e7aaf5febd45ec74274a60d3714ebe316edc144543"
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
trap 'rm -rf "$tmp"' EXIT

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
tar -xzf "$tmp/$archive" -C "$dest" mbx
chmod 0755 "$dest/mbx"
"$dest/mbx" --version

case ":${PATH}:" in
  *":${dest}:"*) ;;
  *) echo "mbx: add ${dest} to PATH to use it" ;;
esac
