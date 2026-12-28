#!/usr/bin/env bash
# The T3 session view (layers/t3-env/view) against the newest T3 nightly.
#
# T3's API is not a stable one and desktops ask for new nightlies all the time,
# so a change there must show here first. Runs in two jobs of .gitlab-ci.yml: on a
# merge request that touches the layer, and daily, where T3_NIGHTLY_REPORT=1 has
# scripts/ci/t3-nightly-report.sh open or close the issue.
#
# Exit 1 means the view does not work with that nightly, 2 that the check itself
# could not run (no release, no build): that files nothing.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 2
repo=https://github.com/pingdotgg/t3code/releases
work=$(mktemp -d "${TMPDIR:-/tmp}/t3-nightly-XXXXXX") || exit 2
trap 'rm -rf "$work"' EXIT
stop() {
  echo "t3-nightly: $1" >&2
  exit 2
}

version=${T3_NIGHTLY_VERSION:-}
if [ -z "$version" ]; then
  curl -fsSL --retry 3 "https://api.github.com/repos/pingdotgg/t3code/releases?per_page=30" -o "$work/releases.json" || stop "cannot list T3's releases"
  # Newest by date, with this host's archive uploaded.
  version=$(jq -r '[.[] | select(.draft | not) | select(.tag_name | test("^v[0-9.]+-nightly[.][0-9.]+$"))
    | select(any(.assets[]; .name | test("^t3-.*-linux-x64[.]tar[.]gz$")))]
    | sort_by(.published_at) | last | .tag_name // "" | ltrimstr("v")' "$work/releases.json")
fi
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+-nightly\.[0-9.]+$ ]] || stop "no nightly found"
echo "T3 $version"

archive=t3-$version-linux-x64.tar.gz
curl -fsSL --retry 3 "$repo/download/v$version/$archive" -o "$work/$archive" || stop "cannot download $archive"
curl -fsSL --retry 3 "$repo/download/v$version/SHA256SUMS" -o "$work/SHA256SUMS" || stop "cannot download SHA256SUMS"
(cd "$work" && grep -F "  $archive" SHA256SUMS | sha256sum --check --strict -) || stop "wrong checksum"
mkdir "$work/t3"
tar -xzf "$work/$archive" -C "$work/t3" --strip-components=1 || stop "cannot unpack $archive"

build() { nix build -L -o "$work/$1" ".#$2" || stop "cannot build $2"; }
build rig rig
build runtime rig-runtime
build root agents-t3-env-root
node=$(nix build --no-link --print-out-paths --inputs-from . nixpkgs#nodejs-slim_26)/bin/node || stop "no node"

# Twice: a loaded runner can miss one of the test's time limits.
for try in 1 2; do
  "$node" layers/t3-env/e2e/view.mjs --t3 "$work/t3/t3" --runtime "$work/runtime/bin/rig-runtime" \
    --rig "$work/rig/bin/rig" --bin "$work/root/bin" 2>&1 | tee "$work/log"
  result=${PIPESTATUS[0]}
  [ "$result" -ne 0 ] || break
  echo "try $try failed"
done
if [ -n "${T3_NIGHTLY_REPORT:-}" ]; then
  bash scripts/ci/t3-nightly-report.sh "$result" "$version" "$work/log" || exit 2
fi
exit "$result"
