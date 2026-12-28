#!/usr/bin/env bash
#
# Guard which package versions a release uploads the CLI under.
#
# A release goes to `latest` and its version. The commit is only the name of an
# upload that has no version: a third copy of the same files under the commit
# made every publish slower and nothing reads it.
#
# No network: a stub `upload-generic-package.sh` records its arguments.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# publish-cli.sh runs the upload script that lies next to it and reads VERSION
# and dist/ from the working directory, so give it its own root.
mkdir -p "$tmp/scripts/ci" "$tmp/dist"
cp "$repo/scripts/ci/publish-cli.sh" "$tmp/scripts/ci/"
printf '1.2.3\n' >"$tmp/VERSION"
touch "$tmp/dist/rig-runtime-linux-x64.gz" "$tmp/dist/rig-runtime-linux-x64.gz.sha256"
cat >"$tmp/scripts/ci/upload-generic-package.sh" <<'EOS'
#!/usr/bin/env bash
printf '%s\n' "$*" >>uploads
EOS

cli="dist/rig-linux-x64 dist/rig-linux-arm64 dist/rig-darwin-arm64 dist/rig-darwin-x64 install.sh"
runtime="rig-runtime 1.2.3 dist/rig-runtime-linux-x64.gz dist/rig-runtime-linux-x64.gz.sha256"

# expect_uploads <case> <RIG_RELEASE_VERSION> <package version>...
expect_uploads() {
  local name="$1" release="$2" want="" tag
  shift 2
  for tag in "$@"; do want+="rig $tag $cli"$'\n'; done
  want+="$runtime"
  rm -f "$tmp/uploads"
  (cd "$tmp" && RIG_RELEASE_VERSION="$release" CI_COMMIT_SHORT_SHA=abcd1234 \
    bash scripts/ci/publish-cli.sh)
  # No diff: the runner has none.
  if [[ "$(<"$tmp/uploads")" != "$want" ]]; then
    printf 'publish-cli test: %s uploaded the wrong packages\nwant:\n%s\ngot:\n%s\n' \
      "$name" "$want" "$(<"$tmp/uploads")" >&2
    exit 1
  fi
}

expect_uploads "a release" 1.2.3 latest 1.2.3
expect_uploads "an upload without a version" "" latest abcd1234

echo "publish-cli test: ok"
