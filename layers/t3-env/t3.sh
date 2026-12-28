#!/bin/sh
# `t3` in a T3 home.
#
# T3 desktop's SSH launcher runs a script that first asks a `t3` on PATH for its
# version, then looks for the release it wants in ~/.t3/runtime/versions, then
# downloads it (about 520 MB unpacked). This stand-in uses the first question to
# prepare the second: it reads the wanted version from the script that called
# it, has the runtime fetch that release once for every home, and links it where
# the script looks next. It then fails, so the script goes on by itself. When
# anything goes wrong the script downloads the release, as on any host.
#
# Called by anything else, it runs the release linked last.
versions="$HOME/.t3/runtime/versions"

# The launcher's script is an argument of the shell that called this one.
wanted=$(
  tr '\0' '\n' <"/proc/$PPID/cmdline" 2>/dev/null | tail -n +2 | while IFS= read -r arg; do
    [ -f "$arg" ] || continue
    sed -n "s/^T3_ARCHIVE_VERSION='\([0-9A-Za-z.-]*\)'\$/\1/p" "$arg" | head -n 1
    break
  done
)

if [ -z "$wanted" ]; then
  latest=
  for release in "$versions"/*; do
    [ -x "$release/t3" ] || continue
    # -nt follows links, and a release's own time is when it was published.
    if [ -z "$latest" ] || [ -n "$(find "$release" -prune -newer "$latest")" ]; then
      latest=$release
    fi
  done
  [ -n "$latest" ] && exec "$latest/t3" "$@"
  echo "t3: connect T3 Code to this home first; it brings its own server" >&2
  exit 1
fi

[ -x "$versions/$wanted/t3" ] && exit 1

fetch() {
  [ -n "${RIG_RUNTIME_URL:-}" ] && [ -n "${RIG_RUNTIME_TOKEN:-}" ] || return 1
  # The token goes in on stdin, not on a command line others could list.
  printf 'header = "authorization: Bearer %s"\n' "$RIG_RUNTIME_TOKEN" |
    curl --config - --silent --show-error --fail-with-body --max-time 600 \
      --header 'content-type: application/json' \
      --data "{\"version\":\"$wanted\"}" \
      "$RIG_RUNTIME_URL/v1/homes/artifacts/t3" 2>&1
}

mkdir -p "$versions"
if answer=$(fetch) && path=$(printf '%s' "$answer" | jq -er .path 2>/dev/null) && [ -x "$path/t3" ]; then
  # An empty directory is what an older home had mounted here.
  rmdir "$versions/$wanted" 2>/dev/null
  ln -sn "$path" "$versions/$wanted" 2>/dev/null
else
  printf '%s t3 %s is not from the shared cache: %s\n' \
    "$(date -u +%FT%TZ)" "$wanted" "$answer" >>"$HOME/.t3/rig-t3.log"
fi
exit 1
