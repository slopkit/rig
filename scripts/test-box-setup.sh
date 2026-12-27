#!/usr/bin/env bash
# Smoke test of `rig box setup --yes` on Debian, in a container.
#
# A non-root user runs setup twice in debian:stable-slim with stub `systemctl`,
# `loginctl`, `t3` and (unless --apt) `bwrap` on PATH, then checks what a real
# host would end up with: the systemd user unit, T3's settings.json with the Rig
# provider, the administrative token, T3's scoped token and T3's service.env
# pointing at the runtime, `[acp] agents` in the rig config, and a second run
# that changes nothing. The runtime is a stub on the host's loopback
# (`/healthz` and `/v1/tokens` in Python, the container on the host network):
# it mints a JWT-shaped token for any 64-hex administrative token.
# No systemd, T3 download or network is involved, except `--apt`,
# which installs Debian's real bubblewrap so the sandbox check probes a real
# user namespace (a rootless container usually refuses one; the step then
# reports `blocked` with its fix, which is what the test checks).
#
# Usage:
#   bash scripts/test-box-setup.sh                         # builds rig-cli (debug)
#   bash scripts/test-box-setup.sh --binary dist/rig-linux-x64
#   bash scripts/test-box-setup.sh --apt --image debian:testing-slim
#
# Needs podman or docker (RIG_CONTAINER picks one). A binary linked against
# /nix/store (a local `cargo build` on NixOS) runs with /nix mounted read-only;
# the static musl build (`scripts/build-rig-musl.sh`) needs nothing.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary=""
image="debian:stable-slim"
apt=0
while [ $# -gt 0 ]; do
  case "$1" in
    --binary) binary="$2"; shift 2 ;;
    --image) image="$2"; shift 2 ;;
    --apt) apt=1; shift ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

engine="${RIG_CONTAINER:-}"
if [ -z "$engine" ]; then
  for candidate in podman docker; do
    if command -v "$candidate" >/dev/null 2>&1; then engine="$candidate"; break; fi
  done
fi
if [ -z "$engine" ]; then
  echo "test-box-setup: no podman or docker on PATH" >&2
  exit 2
fi

if [ -z "$binary" ]; then
  (cd "$root/rig-cli" && cargo build --quiet)
  binary="${CARGO_TARGET_DIR:-$root/rig-cli/target}/debug/rig"
fi
binary="$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")"
[ -x "$binary" ] || { echo "test-box-setup: $binary is not executable" >&2; exit 2; }

work="$(mktemp -d)"
stub=""
trap '[ -n "$stub" ] && kill "$stub" 2>/dev/null; rm -rf "$work"' EXIT
mkdir -p "$work/stubs" "$work/rig"
cp "$binary" "$work/rig/rig"

python3 "$root/scripts/box-stub-runtime.py" "$work/port" &
stub=$!
for _ in $(seq 50); do [ -s "$work/port" ] && break; sleep 0.1; done
port="$(cat "$work/port")"

cat > "$work/stubs/systemctl" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$STUB_STATE/systemctl.log"
case "$2" in
  show-environment|daemon-reload) exit 0 ;;
  enable) : > "$STUB_STATE/enabled"; exit 0 ;;
  start|restart) : > "$STUB_STATE/active"; exit 0 ;;
  is-enabled) if [ -e "$STUB_STATE/enabled" ]; then echo enabled; exit 0; fi; echo disabled; exit 1 ;;
  is-active) if [ -e "$STUB_STATE/active" ]; then echo active; exit 0; fi; echo inactive; exit 3 ;;
esac
exit 1
EOF
cat > "$work/stubs/loginctl" <<'EOF'
#!/bin/sh
echo no
EOF
cat > "$work/stubs/t3" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$STUB_STATE/t3.log"
case "$1" in
  --version) echo "t3 v0.1.17-nightly.20261219.6451"; exit 0 ;;
  status)
    if [ -e "$STUB_STATE/t3-up" ]; then installed=true; else installed=false; fi
    echo "{\"service\": {\"supported\": true, \"installed\": $installed}}"
    exit 0 ;;
  up) : > "$STUB_STATE/t3-up"; exit 0 ;;
  service) exit 0 ;;
esac
exit 1
EOF
if [ "$apt" = 0 ]; then
  printf '#!/bin/sh\nexit 0\n' > "$work/stubs/bwrap"
fi
chmod +x "$work"/stubs/* "$work/rig/rig"

cat > "$work/inside.sh" <<'EOF'
#!/bin/sh
set -eu
fail() { echo "FAIL: $*" >&2; exit 1; }
if [ "$BOX_APT" = 1 ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq >/dev/null && apt-get install -y -qq bubblewrap >/dev/null
fi
useradd -m -s /bin/sh box
mkdir -p /tmp/state && chown box /tmp/state
cat > /tmp/run.sh <<'INNER'
#!/bin/sh
set -eu
fail() { echo "FAIL: $*" >&2; exit 1; }
export HOME=/home/box USER=box PATH=/opt/stubs:/usr/local/bin:/usr/bin:/bin STUB_STATE=/tmp/state
export RIG_RUNTIME_PORT="$BOX_PORT" RIG_BOX_RUNTIME_WAIT_SECS=10
mkdir -p "$HOME/.config/rig"
printf '[analytics]\nenabled = false\n' > "$HOME/.config/rig/config.toml"
set +e
/opt/rig/rig box setup --yes --agents echo,claude-code --with t3-env --set hostname=t3.box.test > /tmp/first.log 2>&1
first=$?
set -e
cat /tmp/first.log
if [ "$BOX_APT" = 1 ]; then
  grep -q '\[1/7\] sandbox' /tmp/first.log || fail "no sandbox step"
  if [ "$first" != 0 ]; then
    grep -q 'blocked:' /tmp/first.log || fail "setup failed without a blocker"
    echo "note: the container refused a user namespace; setup reported it (exit $first)"
  fi
else
  [ "$first" = 0 ] || fail "first run exited $first"
fi
unit="$HOME/.config/systemd/user/rig-runtime.service"
grep -q 'Environment="RIG_RUNTIME_PLAIN=1"' "$unit" || fail "unit: $(cat "$unit")"
grep -q 'runtime start --foreground" "/home/box/.config/rig/box-admin-token" "/opt/rig/rig"' "$unit" || fail "unit: $(cat "$unit")"
admin="$(cat "$HOME/.config/rig/box-admin-token")"
[ "${#admin}" = 64 ] || fail "admin token: $admin"
token="$(cat "$HOME/.config/rig/box-runtime-token")"
[ "$token" = rigjwt1.stub.1 ] || fail "T3 token: $token"
for file in box-admin-token box-runtime-token; do
  [ "$(stat -c %a "$HOME/.config/rig/$file")" = 600 ] || fail "$file mode"
done
grep -qx "RIG_RUNTIME_URL=http://127.0.0.1:$BOX_PORT" "$HOME/.t3/service.env" || fail "service.env: $(cat "$HOME/.t3/service.env")"
grep -qx "RIG_RUNTIME_TOKEN=$token" "$HOME/.t3/service.env" || fail "service.env token"
if grep -q "$admin" "$HOME/.t3/service.env"; then fail "the administrative token reached T3"; fi
grep -q -- '--user start rig-runtime.service' /tmp/state/systemctl.log || fail "runtime not started"
grep -q 'up --yes --no-connect --no-lan' /tmp/state/t3.log || fail "t3 up not run"
grep -q '"commandPath": "/opt/rig/rig"' "$HOME/.t3/userdata/settings.json" || fail "settings: $(cat "$HOME/.t3/userdata/settings.json")"
grep -q 'agents = \["echo", "claude-code"\]' "$HOME/.config/rig/config.toml" || fail "config: $(cat "$HOME/.config/rig/config.toml")"
grep -q 'enabled = false' "$HOME/.config/rig/config.toml" || fail "config lost [analytics]"
grep -q 'reverse_proxy 127.0.0.1:3773' /tmp/first.log || fail "no Caddy snippet"
grep -q 'sudo loginctl enable-linger box' /tmp/first.log || fail "no linger hint"

before="$(cat /tmp/state/systemctl.log | wc -l)"
settings="$(cat "$HOME/.t3/userdata/settings.json")"
set +e
/opt/rig/rig box setup --yes --agents echo,claude-code > /tmp/second.log 2>&1
second=$?
set -e
[ "$second" = "$first" ] || fail "second run exited $second, first $first"
tail -n +"$((before + 1))" /tmp/state/systemctl.log | grep -Eq '^--user (daemon-reload|enable|start|restart)( |$)' && fail "second run touched systemd"
[ "$(grep -c '^up ' /tmp/state/t3.log)" = 1 ] || fail "t3 up ran twice"
[ "$(cat "$HOME/.t3/userdata/settings.json")" = "$settings" ] || fail "settings rewritten"
[ "$(cat "$HOME/.config/rig/box-runtime-token")" = "$token" ] || fail "a valid T3 token was re-minted"
/opt/rig/rig box status
echo "test-box-setup: ok"
INNER
chmod +x /tmp/run.sh
su box -s /bin/sh -c "BOX_APT=$BOX_APT BOX_PORT=$BOX_PORT /tmp/run.sh"
EOF
chmod +x "$work/inside.sh"

mounts=(-v "$work/stubs:/opt/stubs:ro" -v "$work/rig:/opt/rig:ro" -v "$work/inside.sh:/opt/inside.sh:ro")
if grep -q '/nix/store' <(head -c 4096 "$binary" | tr -c '[:print:]' '\n'); then
  mounts+=(-v /nix:/nix:ro)
fi
"$engine" run --rm --network host -e BOX_APT="$apt" -e BOX_PORT="$port" "${mounts[@]}" "$image" /bin/sh /opt/inside.sh
