#!/usr/bin/env bash
# Install the latest Rig CLI into ~/.local/bin/rig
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

if [ "${RIG_INSTALL_SOURCED:-}" = 1 ]; then
  return 0
fi

GITLAB_HOST="${RIG_GITLAB_HOST:-gitlab.techtailors.net}"
PROJECT="${RIG_GITLAB_PROJECT:-slopkit%2Frig}"
VERSION="${RIG_VERSION:-latest}"
DEST="${RIG_BIN:-$HOME/.local/bin/rig}"
FILE="$(rig_cli_artifact "$(uname -s)" "$(uname -m)")"

if ! command -v curl >/dev/null 2>&1; then
  echo "rig: curl is required" >&2
  exit 1
fi

url="https://${GITLAB_HOST}/api/v4/projects/${PROJECT}/packages/generic/rig/${VERSION}/${FILE}"
dir="$(dirname "$DEST")"
mkdir -p "$dir"

tmp="$(mktemp)"
cleanup() { rm -f "$tmp"; }
trap cleanup EXIT

echo "rig: downloading ${FILE} ${VERSION} from ${GITLAB_HOST}"
curl_flags=(-fL --retry 5 --retry-delay 2)
if [ -t 2 ]; then
  curl_flags+=(--progress-bar)
else
  curl_flags+=(-sS)
fi
curl "${curl_flags[@]}" -o "$tmp" "$url"

magic="$(od -An -N4 -tx1 "$tmp" | tr -d ' \n')"
os="$(uname -s)"
case "$os" in
  Linux)
    if [ "$magic" != "7f454c46" ]; then
      echo "rig: download was not an ELF binary" >&2
      exit 1
    fi
    ;;
  Darwin)
    case "$magic" in
      cffaedfe|feedfacf|cafebabe) ;;
      *)
        echo "rig: download was not a Mach-O binary" >&2
        exit 1
        ;;
    esac
    ;;
esac

chmod 0755 "$tmp"
mv "$tmp" "$DEST"
trap - EXIT

echo "rig: installed ${DEST} (${FILE})"

case ":${PATH}:" in
  *":${dir}:"*) ;;
  *)
    echo "rig: ${dir} is not on PATH. Add this to your shell rc:" >&2
    echo "  export PATH=\"${dir}:\$PATH\"" >&2
    ;;
esac
