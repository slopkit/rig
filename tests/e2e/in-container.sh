#!/usr/bin/env bash
# End-to-end exercise of the whole rig tool. Runs *inside* a throwaway
# container (see run.sh) so nothing leaks onto the developer machine.
#
# Nothing here is wired into CI: it pulls real images from repo.slopkit.dev,
# bootstraps nix-portable, and builds/realizes a session root, so it needs
# network, a privileged container, and several minutes.
set -euo pipefail

export PATH="$HOME/.local/bin:$PATH"
export DEBIAN_FRONTEND=noninteractive

trap 'rc=$?; if [ "$rc" -ne 0 ]; then
  printf "\n--- debug: runtime.log ---\n"; cat "$HOME/.config/rig/runtime.log" 2>/dev/null || true
  printf "\n--- debug: rig cache ---\n"; find "$HOME/.cache/rig" -maxdepth 4 2>/dev/null | head -40 || true
  printf "\n--- debug: data dir ---\n"; find "$HOME/.local/share/rig" -maxdepth 2 2>/dev/null | head -20 || true
fi' EXIT

say()  { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; }
ok()   { printf '\033[1;32m  ok:\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31mFAIL: %s\033[0m\n' "$*" >&2; exit 1; }

must_contain() {
  local haystack="$1" needle="$2" what="$3"
  case "$haystack" in
    *"$needle"*) ok "$what" ;;
    *) fail "$what: missing '$needle' in output:
$haystack" ;;
  esac
}

AGENT="${RIG_E2E_AGENT:?RIG_E2E_AGENT is required}"
SESSION="${RIG_E2E_SESSION:?RIG_E2E_SESSION is required}"
PORT="${RIG_E2E_PORT:-18080}"
SOURCE="${RIG_E2E_SOURCE:-install}"
INSTALL_URL="${RIG_E2E_INSTALL_URL:-https://rig.slopkit.dev/install.sh}"

# Pin the runtime credential so the script can mint a session token and check
# bearer auth directly.
export RIG_RUNTIME_TOKEN="${RIG_RUNTIME_TOKEN:-dev}"
export KIT_RUNTIME_TOKEN="$RIG_RUNTIME_TOKEN"

say "install base tools"
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  curl git ca-certificates xz-utils gzip tar procps python3-minimal >/dev/null
rm -rf /var/lib/apt/lists/*
ok "curl git ca-certificates python3"

say "install rig"
if [ "$SOURCE" = "bin" ]; then
  # The published installer only exists to provide nix-portable + bwrap here;
  # we then replace the CLI and runtime with the caller's builds.
  curl -fsSL "$INSTALL_URL" | RIG_VERSION="${RIG_VERSION:-latest}" bash
  [ -n "${RIG_E2E_RIG_BIN:-}" ] || fail "RIG_E2E_RIG_BIN is required for source=bin"
  [ -x "${RIG_E2E_RUNTIME_BIN:-}" ] || fail "RIG_E2E_RUNTIME_BIN is required for source=bin"
  cp "$RIG_E2E_RIG_BIN" "$HOME/.local/bin/rig"
  chmod +x "$HOME/.local/bin/rig"
  export RIG_RUNTIME_BIN="$RIG_E2E_RUNTIME_BIN"
  ok "installed CLI from $RIG_E2E_RIG_BIN, runtime from $RIG_RUNTIME_BIN"
else
  RIG_VERSION="${RIG_VERSION:-latest}" \
    bash -c "curl -fsSL '$INSTALL_URL' | bash"
  ok "installed via $INSTALL_URL"
fi

command -v rig >/dev/null || fail "rig not on PATH after install"
command -v nix >/dev/null || fail "nix not available after install"
if ! command -v bwrap >/dev/null; then
  echo "rig: no bwrap on PATH — session create will fail" >&2
fi

say "rig version"
VERSION_OUT="$(rig version)"
echo "$VERSION_OUT"
[ -n "$VERSION_OUT" ] || fail "empty version output"
ok "version prints"

say "disable telemetry for this run"
rig config analytics off
ok "analytics off"

say "start background runtime on :$PORT"
rig runtime start --port "$PORT"
rig runtime status --json

say "authoring: workspace new"
WS=/tmp/rig-e2e-ws
rig workspace new "$WS"
[ -f "$WS/flake.nix" ] || fail "workspace new did not create flake.nix"
ok "workspace scaffolded at $WS"

say "pull $AGENT"
rig pull "$AGENT"
ok "pulled"

# Leaf artifact name: strip `<repo>/` and `:tag`/`@tag`.
AGENT_LEAF="${AGENT##*/}"
AGENT_LEAF="${AGENT_LEAF%%:*}"; AGENT_LEAF="${AGENT_LEAF%%@*}"

say "agent list (pulled)"
AGENTS_OUT="$(rig agent list --pulled)"
echo "$AGENTS_OUT"
must_contain "$AGENTS_OUT" "$AGENT_LEAF" "pulled agent '$AGENT_LEAF' is listed"

say "layer list (pulled)"
rig layer list --pulled || true

say "session create $SESSION"
CREATE="$(rig session create --agent "$AGENT" --name "$SESSION" --backend nix)"
echo "$CREATE"
must_contain "$CREATE" "$SESSION" "session create mentions the name"

say "session list"
rig session list

say "session get"
rig session get "$SESSION" --json || rig session get "$SESSION"

say "shell into the session"
SHELL_OUT="$(rig shell "$SESSION" --script 'echo RIG_E2E_SHELL_OK; pwd; echo HOME=$HOME')"
echo "$SHELL_OUT"
must_contain "$SHELL_OUT" "RIG_E2E_SHELL_OK" "shell ran inside the session"
must_contain "$SHELL_OUT" "/home/agent/workdir" "shell cwd is /home/agent/workdir"

say "web: healthz + summary page"
# The local background runtime serves TLS with a self-signed cert.
HEALTH="$(curl -fsS -k "https://127.0.0.1:${PORT}/healthz")"
echo "$HEALTH"
must_contain "$HEALTH" '"ok":true' "healthz ok"

SUMMARY="$(curl -fsS -k "https://127.0.0.1:${PORT}/")"
must_contain "$SUMMARY" "Sessions on this host" "summary page renders"

say "web: session detail via login ticket"
LOGIN_URL="$(printf '%s\n' "$CREATE" | grep -oE "https?://[^[:space:]]*/sessions/[^[:space:]]+login=[^[:space:]]+" | head -n1 || true)"
[ -n "$LOGIN_URL" ] || fail "session create printed no login link: $CREATE"
curl -fsS -k -c /tmp/rig-e2e-cookies -b /tmp/rig-e2e-cookies -L "$LOGIN_URL" -o /tmp/rig-e2e-detail.html
must_contain "$(cat /tmp/rig-e2e-detail.html)" "session-chrome" "detail page renders after login"
# Replay of the one-time ticket must be rejected.
code="$(curl -sk -o /dev/null -w '%{http_code}' "$LOGIN_URL")"
[ "$code" = "401" ] || fail "replayed login ticket returned $code, want 401"
ok "login ticket is one-time (replay 401)"

say "session token: mint + ACP WebSocket auth"
TOKEN_JSON="$(curl -fsS -k -X POST -H "Authorization: Bearer $RIG_RUNTIME_TOKEN" \
  "https://127.0.0.1:${PORT}/v1/sessions/${SESSION}/token")"
TOKEN="$(printf '%s' "$TOKEN_JSON" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')"
[ -n "$TOKEN" ] || fail "session token mint returned no token: $TOKEN_JSON"
ok "minted a session token"

cat > /tmp/rig-ws-check.py <<'PY'
import base64, json, os, socket, ssl, struct, sys

host, port, mode = sys.argv[1], int(sys.argv[2]), sys.argv[3]
value = sys.argv[4] if len(sys.argv) > 4 else ""
other = sys.argv[5] if len(sys.argv) > 5 else ""
show_proto = len(sys.argv) > 6 and sys.argv[6] == "proto"


def send_text(sock, text):
    payload = text.encode()
    mask = os.urandom(4)
    header = bytearray([0x81])
    n = len(payload)
    if n < 126:
        header.append(0x80 | n)
    elif n < 65536:
        header.append(0x80 | 126)
        header += struct.pack(">H", n)
    else:
        header.append(0x80 | 127)
        header += struct.pack(">Q", n)
    header += mask
    sock.sendall(bytes(header) + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))


def recv_text(sock):
    hdr = sock.recv(2)
    if len(hdr) < 2:
        return None
    b1 = hdr[1]
    length = b1 & 0x7F
    if length == 126:
        length = struct.unpack(">H", sock.recv(2))[0]
    elif length == 127:
        length = struct.unpack(">Q", sock.recv(8))[0]
    masked = b1 & 0x80
    mask = sock.recv(4) if masked else b""
    data = b""
    while len(data) < length:
        chunk = sock.recv(length - len(data))
        if not chunk:
            break
        data += chunk
    if masked:
        data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
    return data.decode("utf-8", "replace")


ctx = ssl._create_unverified_context()
sock = ctx.wrap_socket(
    socket.create_connection((host, port), timeout=5), server_hostname=host
)
sock.settimeout(8)
key = base64.b64encode(os.urandom(16)).decode("ascii")
lines = [
    "GET /v1/acp HTTP/1.1",
    f"Host: {host}:{port}",
    "Upgrade: websocket",
    "Connection: Upgrade",
    "Sec-WebSocket-Version: 13",
    f"Sec-WebSocket-Key: {key}",
]
if mode == "token":
    lines.append(f"Sec-WebSocket-Protocol: rig.acp.token.{value}")
elif mode == "first":
    lines.append("Sec-WebSocket-Protocol: rig.acp.first-message")
elif mode == "bearer":
    lines.append(f"Authorization: Bearer {value}")
sock.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("ascii"))
try:
    data = sock.recv(4096).decode("latin1")
except OSError:
    print("000")
    sys.exit(0)
status = data.split("\r\n", 1)[0].split(" ")[1] if data else "000"
proto = ""
for header_line in data.split("\r\n")[1:]:
    if not header_line:
        break
    name, _, val = header_line.partition(":")
    if name.strip().lower() == "sec-websocket-protocol":
        proto = val.strip()
        break
if not other or status != "101":
    print(f"{status} proto={proto}" if show_proto else status)
    sock.close()
    sys.exit(0)
# Handshake authenticated; now exercise an in-band call against `other`.
send_text(sock, json.dumps({
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params": {"protocolVersion": 1, "clientInfo": {"name": "e2e", "version": "0"}},
}))
recv_text(sock)
send_text(sock, json.dumps({
    "jsonrpc": "2.0",
    "id": 2,
    "method": "session/load",
    "params": {"sessionId": other, "cwd": "/home/agent/workdir", "mcpServers": []},
}))
print("load:" + (recv_text(sock) or ""))
sock.close()
PY

ws_status() { python3 /tmp/rig-ws-check.py 127.0.0.1 "$PORT" "$1" "$2"; }

code="$(ws_status token "$TOKEN")"
[ "$code" = "101" ] || fail "session-token ACP WS handshake returned $code, want 101"
ok "session token opens the ACP WebSocket"

# A browser aborts a WebSocket handshake unless the server selects one of the
# offered subprotocols, so the ACP server must echo the one it authenticated
# with.
proto="$(python3 /tmp/rig-ws-check.py 127.0.0.1 "$PORT" token "$TOKEN" "" proto)"
must_contain "$proto" "proto=rig.acp.token.$TOKEN" \
  "session-token handshake echoes the selected subprotocol"
proto="$(python3 /tmp/rig-ws-check.py 127.0.0.1 "$PORT" first "" "" proto)"
must_contain "$proto" "proto=rig.acp.first-message" \
  "first-message handshake echoes the selected subprotocol"

code="$(ws_status none "")"
[ "$code" = "401" ] || fail "credential-less ACP WS handshake returned $code, want 401"
ok "ACP WebSocket rejects a credential-less handshake"

code="$(ws_status bearer "$RIG_RUNTIME_TOKEN")"
[ "$code" = "101" ] || fail "bearer ACP WS handshake returned $code, want 101"
ok "global bearer still opens the ACP WebSocket"

# A token without the acp scope must not open the handshake.
NOSCOPE_JSON="$(curl -fsS -k -X POST -H "Authorization: Bearer $RIG_RUNTIME_TOKEN" \
  -H 'content-type: application/json' -d '{"scopes":["read"]}' \
  "https://127.0.0.1:${PORT}/v1/sessions/${SESSION}/token")"
NOSCOPE="$(printf '%s' "$NOSCOPE_JSON" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')"
[ -n "$NOSCOPE" ] || fail "no-scope token mint returned no token: $NOSCOPE_JSON"
code="$(ws_status token "$NOSCOPE")"
[ "$code" = "401" ] || fail "no-scope session-token handshake returned $code, want 401"
ok "session token without the acp scope is rejected"

# A token scoped to this session cannot load another session in-band.
CROSS="$(python3 /tmp/rig-ws-check.py 127.0.0.1 "$PORT" token "$TOKEN" "other-session")"
must_contain "$CROSS" "scoped to" "token for another session is rejected in-band"

EXPIRED_JSON="$(curl -fsS -k -X POST -H "Authorization: Bearer $RIG_RUNTIME_TOKEN" \
  -H 'content-type: application/json' -d '{"ttlMs":1000}' \
  "https://127.0.0.1:${PORT}/v1/sessions/${SESSION}/token")"
EXPIRED="$(printf '%s' "$EXPIRED_JSON" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')"
[ -n "$EXPIRED" ] || fail "expired-token mint returned no token: $EXPIRED_JSON"
sleep 2
code="$(ws_status token "$EXPIRED")"
[ "$code" = "401" ] || fail "expired session-token handshake returned $code, want 401"
ok "expired session token is rejected"

say "stop runtime"
rig runtime stop || true

say "PASS: end-to-end"
