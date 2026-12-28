#!/usr/bin/env bash
# Runs T3's own launch script (a copy of what the desktop sends) against `t3.sh`
# and a stub of the runtime's artifact route. The script must find the release
# where the stand-in linked it, and download nothing.
#
#   layers/t3-env/test-t3.sh        needs bash, curl, jq and python3
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  rm -rf "$work"
}
trap cleanup EXIT
version=0.1.19-nightly.20261227.6885
export HOME="$work/home"
mkdir -p "$HOME" "$work/bin" "$work/artifact"
ln -s "$here/t3.sh" "$work/bin/t3"

# A release that only answers `--version`, and stops the launch there.
cat >"$work/artifact/t3" <<'T3'
#!/bin/sh
echo "ran $0 $*" >>"$RAN"
[ "$1" = --version ] && echo "t3 v0.1.19-nightly.20261227.6885" && exit 0
exit 7
T3
chmod +x "$work/artifact/t3"
printf '%s\n' "$version" >"$work/artifact/.install-complete"
export RAN="$work/ran"
: >"$RAN"

python3 -I - "$work" <<'PY' &
import http.server, json, sys
work = sys.argv[1]
class Stub(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["content-length"])).decode()
        with open(work + "/asked", "a") as asked:
            asked.write(f"{self.path} {self.headers['authorization']} {body}\n")
        ok = json.loads(body)["version"] == "0.1.19-nightly.20261227.6885"
        out = json.dumps({"path": work + "/artifact"}).encode() if ok else b"no such release\n"
        self.send_response(200 if ok else 502)
        self.send_header("content-length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)
    def log_message(self, *args):
        pass
server = http.server.HTTPServer(("127.0.0.1", 0), Stub)
with open(work + "/port.new", "w") as port:
    port.write(str(server.server_port))
import os
os.rename(work + "/port.new", work + "/port")
server.serve_forever()
PY
pids+=($!)
for _ in $(seq 100); do [ -s "$work/port" ] && break; sleep 0.1; done
RIG_RUNTIME_URL="http://127.0.0.1:$(cat "$work/port")"
export RIG_RUNTIME_URL RIG_RUNTIME_TOKEN=home-token
# The first launch would otherwise fall back to a real download.
export https_proxy=http://127.0.0.1:1

fail() { echo "FAIL $1" >&2; ls -lR "$HOME/.t3" >&2 || true; cat "$work"/{asked,ran,out} "$HOME/.t3/rig-t3.log" >&2 2>/dev/null; exit 1; }
launch() {
  PATH="$work/bin:$PATH" bash -c "exec sh -s -- key launcher" \
    <"$here/fixtures/launch-$version.sh" >"$work/out" 2>&1 || true
}

# What a home had as a mount point before.
mkdir -p "$HOME/.t3/runtime/versions/$version"
launch
[ "$(cat "$work/asked")" = "/v1/homes/artifacts/t3 Bearer home-token {\"version\":\"$version\"}" ] ||
  fail "the version is asked for once, with the home's token"
[ "$(readlink "$HOME/.t3/runtime/versions/$version")" = "$work/artifact" ] || fail "the release is linked"
grep -q "ran $HOME/.t3/runtime/versions/$version/t3 --version" "$RAN" || fail "the launcher runs the linked release"

launch
[ "$(wc -l <"$work/asked")" = 1 ] || fail "a linked release is not asked for again"

# Someone typing `t3` gets the same release.
[ "$("$work/bin/t3" --version)" = "t3 v$version" ] || fail "t3 runs the linked release"

# No runtime: the launcher goes on to its own download.
rm "$HOME/.t3/runtime/versions/$version"
RIG_RUNTIME_URL='' launch
grep -q 'Could not download t3' "$work/out" || fail "without the runtime the launcher downloads by itself"
grep -q "t3 $version is not from the shared cache" "$HOME/.t3/rig-t3.log" || fail "the reason is in the log"
echo "ok t3-env: the launcher uses the shared release"
