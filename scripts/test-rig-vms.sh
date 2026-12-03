#!/usr/bin/env bash
# Boot each supported distro as a QEMU VM, install rig, pull an agent, create a
# session, then delete the overlay (keep downloaded disks).
#
# Disks come from images.linuxcontainers.org (`disk.qcow2` from the Incus
# split VM images). QEMU boots them; no incusd.
# Native arch uses KVM when /dev/kvm is there. Foreign arch uses TCG.
#
# Usage:
#   bash scripts/test-rig-vms.sh
#   bash scripts/test-rig-vms.sh --only ubuntu-latest,debian --arch x86_64
#   bash scripts/test-rig-vms.sh --binary dist/rig-linux-x64 --keep
if [ "${RIG_VM_TEST_SOURCED:-}" != 1 ]; then
  set -euo pipefail
fi

VM_GUESTS=(
  ubuntu-latest
  debian
  arch
  nixos
  fedora
  gentoo
)

VM_SELECTED=("${VM_GUESTS[@]}")
VM_ARCHES=(x86_64 aarch64)
VM_KEEP=0
VM_BINARY=""
VM_AGENT="${RIG_VM_AGENT:-agency-tester:latest}"
VM_INSTALL_URL="${RIG_VM_INSTALL_URL:-https://rig.slopkit.dev/install.sh}"
VM_SSH_USER="${RIG_VM_SSH_USER:-}"
VM_LXC_BASE="${RIG_VM_LXC_BASE:-https://images.linuxcontainers.org/images}"

VM_QEMU_PIDS=()
VM_QEMU_OVERLAYS=()
VM_QEMU_SEEDS=()
VM_QEMU_WORKDIR=""

vm_host_arch() {
  local a="${RIG_VM_HOST_ARCH:-$(uname -m)}"
  case "$a" in
    amd64 | x86_64) printf '%s\n' "x86_64" ;;
    arm64 | aarch64) printf '%s\n' "aarch64" ;;
    *) printf '%s\n' "$a" ;;
  esac
}

vm_instance_name() {
  printf 'rig-vm-%s-%s\n' "$1" "$2"
}

vm_arches_for() {
  case "$1" in
    arch | gentoo) printf '%s\n' "x86_64" ;;
    ubuntu-latest | debian | fedora | nixos)
      printf '%s\n' "x86_64"
      printf '%s\n' "aarch64"
      ;;
    *)
      echo "unknown guest: $1" >&2
      return 1
      ;;
  esac
}

vm_accel() {
  if [ "$1" = "$(vm_host_arch)" ]; then
    printf '%s\n' "kvm"
  else
    printf '%s\n' "tcg"
  fi
}

vm_lxc_relpath() {
  local guest="$1"
  local arch="$2"
  local cpu="amd64"
  if [ "$arch" = "aarch64" ]; then
    cpu="arm64"
  fi
  case "$guest" in
    ubuntu-latest) printf '%s\n' "ubuntu/resolute/${cpu}/cloud" ;;
    debian) printf '%s\n' "debian/trixie/${cpu}/cloud" ;;
    arch) printf '%s\n' "archlinux/current/${cpu}/cloud" ;;
    nixos) printf '%s\n' "nixos/26.05/${cpu}/default" ;;
    fedora) printf '%s\n' "fedora/44/${cpu}/cloud" ;;
    gentoo) printf '%s\n' "gentoo/current/${cpu}/openrc" ;;
    *)
      echo "unknown guest: $guest" >&2
      return 1
      ;;
  esac
}

vm_skip_duplicate() {
  local fp1="$3"
  local fp2="$4"
  [ -n "$fp1" ] && [ "$fp1" = "$fp2" ]
}

vm_cache_dir() {
  printf '%s\n' "${XDG_CACHE_HOME:-$HOME/.cache}/rig/vm-images"
}

# Canonical cache name from the Incus relpath. Also accept the older
# ${guest}-${arch}-${date}-disk.qcow2 files from before that rename.
vm_cached_disk() {
  local guest="$1"
  local arch="$2"
  local relpath="$3"
  local date="$4"
  local cache dest legacy
  cache="$(vm_cache_dir)"
  mkdir -p "$cache"
  dest="${cache}/$(printf '%s' "$relpath" | tr / -)-${date}-disk.qcow2"
  legacy="${cache}/${guest}-${arch}-${date}-disk.qcow2"
  if [ -s "$dest" ]; then
    printf '%s\n' "$dest"
    return 0
  fi
  if [ -s "$legacy" ]; then
    ln "$legacy" "$dest" 2>/dev/null || mv "$legacy" "$dest"
  fi
  printf '%s\n' "$dest"
}

vm_cleanup_targets() {
  local t
  for t in "$@"; do
    printf 'rm -f %s\n' "$t"
  done
}

vm_parse_args() {
  VM_SELECTED=("${VM_GUESTS[@]}")
  VM_ARCHES=(x86_64 aarch64)
  VM_KEEP=0
  VM_BINARY=""
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --only)
        IFS=',' read -r -a VM_SELECTED <<<"${2:-}"
        if [ "${#VM_SELECTED[@]}" -eq 0 ] || [ -z "${VM_SELECTED[0]:-}" ]; then
          echo "rig: --only needs a comma-separated guest list" >&2
          return 2
        fi
        shift 2
        ;;
      --arch)
        IFS=',' read -r -a VM_ARCHES <<<"${2:-}"
        if [ "${#VM_ARCHES[@]}" -eq 0 ] || [ -z "${VM_ARCHES[0]:-}" ]; then
          echo "rig: --arch needs x86_64, aarch64, or both" >&2
          return 2
        fi
        shift 2
        ;;
      --keep)
        VM_KEEP=1
        shift
        ;;
      --binary)
        VM_BINARY="${2:-}"
        if [ -z "$VM_BINARY" ]; then
          echo "rig: --binary needs a path" >&2
          return 2
        fi
        shift 2
        ;;
      --agent)
        VM_AGENT="${2:-}"
        shift 2
        ;;
      -h | --help)
        cat <<'EOF'
Usage: scripts/test-rig-vms.sh [options]

  --only ubuntu-latest,debian   Subset of guests
  --arch x86_64|aarch64       Default: both (KVM if native, else TCG)
  --binary PATH              Push this rig over install.sh's download
  --agent name:tag          Default: agency-tester:latest
  --keep                     Leave VMs running (no overlay delete)

Disks are Incus VM images (disk.qcow2) from images.linuxcontainers.org.
Overlays are deleted after each guest. Cached disks stay in
$XDG_CACHE_HOME/rig/vm-images.
EOF
        return 0
        ;;
      *)
        echo "rig: unknown flag $1" >&2
        return 2
        ;;
    esac
  done
}

vm_guest_in_arches() {
  local guest="$1"
  local want="$2"
  local a
  while IFS= read -r a; do
    if [ "$a" = "$want" ]; then
      return 0
    fi
  done < <(vm_arches_for "$guest")
  return 1
}

vm_selected_arches_for() {
  local guest="$1"
  local want
  for want in "${VM_ARCHES[@]}"; do
    if vm_guest_in_arches "$guest" "$want"; then
      printf '%s\n' "$want"
    fi
  done
}

# --- runtime helpers ---

vm_need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "rig: missing $1" >&2
    return 1
  fi
}

# Host-cpu-only qemu has no aarch64 emulator. Full nixpkgs qemu does.
vm_qemu_bin() {
  local arch="$1"
  local name envn cand d
  if [ "$arch" = aarch64 ]; then
    name=qemu-system-aarch64
    envn="${RIG_VM_QEMU_AARCH64:-}"
  else
    name=qemu-system-x86_64
    envn="${RIG_VM_QEMU_X86_64:-}"
    if [ -z "$envn" ] && command -v qemu-kvm >/dev/null 2>&1; then
      command -v qemu-kvm
      return 0
    fi
  fi
  if [ -n "$envn" ] && [ -x "$envn" ]; then
    printf '%s\n' "$envn"
    return 0
  fi
  if command -v "$name" >/dev/null 2>&1; then
    command -v "$name"
    return 0
  fi
  for d in /nix/store/*-qemu-[0-9]*/bin; do
    cand="${d}/${name}"
    if [ -x "$cand" ]; then
      printf '%s\n' "$cand"
      return 0
    fi
  done
  echo "rig: missing ${name} (set RIG_VM_QEMU_${arch^^} or install qemu with that emulator)" >&2
  return 1
}

# qemu-storage-daemon FUSE + debugfs can write regular files but cannot
# create symlinks, so systemd enablement must not use debugfs `symlink`.
vm_debugfs_has_file() {
  local debugfs="$1"
  local part="$2"
  local guest_path="$3"
  local dest="$4"
  rm -f "$dest"
  "$debugfs" -R "dump ${guest_path} ${dest}" "$part" >/dev/null 2>&1 || return 1
  [ -s "$dest" ]
}

# Incus ubuntu/debian cloud images ship no sshd. apt postinst hangs behind
# systemd-firstboot; inject a static musl dropbear instead.
vm_dropbear_static() {
  local arch="$1"
  local f out pkg
  case "$arch" in
    aarch64) pkg="nixpkgs#pkgsCross.aarch64-multiplatform.pkgsStatic.dropbear" ;;
    x86_64) pkg="nixpkgs#pkgsStatic.dropbear" ;;
    *) return 1 ;;
  esac
  if [ -n "${RIG_VM_DROPBEAR:-}" ] && [ -x "${RIG_VM_DROPBEAR}" ]; then
    printf '%s\n' "$RIG_VM_DROPBEAR"
    return 0
  fi
  for f in /nix/store/*-dropbear-static-${arch}-unknown-linux-musl-*/bin/dropbear; do
    if [ -x "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  if command -v nix >/dev/null 2>&1; then
    echo "rig: building static ${arch} dropbear" >&2
    if out="$(nix build --no-link --print-out-paths "$pkg")"; then
      if [ -x "${out}/bin/dropbear" ]; then
        printf '%s\n' "${out}/bin/dropbear"
        return 0
      fi
    fi
  fi
  echo "rig: missing static ${arch} dropbear (set RIG_VM_DROPBEAR)" >&2
  return 1
}

vm_host_dropbearkey() {
  local f
  if command -v dropbearkey >/dev/null 2>&1; then
    command -v dropbearkey
    return 0
  fi
  for f in /nix/store/*-dropbear-202*/bin/dropbearkey; do
    case "$f" in
      *aarch64* | *arm* | *musl*) continue ;;
    esac
    if [ -x "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  echo "rig: missing host dropbearkey" >&2
  return 1
}

# debugfs cannot write through usr-merge symlinks (Fedora: sbin -> bin).
# Copy via a short host path; dump back and compare size so a failed write
# cannot look like success (debugfs often exits 0 after "inode is not a directory").
vm_debugfs_write_file() {
  local debugfs="$1"
  local part="$2"
  local src="$3"
  local dest="$4"
  local mode="${5:-}"
  local dumped want got
  "$debugfs" -w -R "rm ${dest}" "$part" >/dev/null 2>&1 || true
  if ! "$debugfs" -w -R "write ${src} ${dest}" "$part" >/dev/null; then
    return 1
  fi
  if [ -n "$mode" ]; then
    "$debugfs" -w -R "sif ${dest} mode ${mode}" "$part" >/dev/null 2>&1 || true
  fi
  dumped="$(mktemp "${TMPDIR:-/tmp}/rig-debugfs-XXXXXX")"
  if ! "$debugfs" -R "dump ${dest} ${dumped}" "$part" >/dev/null 2>&1; then
    rm -f "$dumped"
    return 1
  fi
  want="$(wc -c < "$src")"
  got="$(wc -c < "$dumped")"
  rm -f "$dumped"
  [ "$want" -eq "$got" ]
}

vm_inject_dropbear() {
  local debugfs="$1"
  local part="$2"
  local work="$3"
  local arch="${4:-}"
  local db dk
  if vm_debugfs_has_file "$debugfs" "$part" /usr/sbin/sshd "${work}/sshd-probe" \
    || vm_debugfs_has_file "$debugfs" "$part" /usr/bin/sshd "${work}/sshd-probe" \
    || vm_debugfs_has_file "$debugfs" "$part" /usr/lib/systemd/system/sshd.service "${work}/sshd-unit" \
    || vm_debugfs_has_file "$debugfs" "$part" /lib/systemd/system/sshd.service "${work}/sshd-unit"; then
    echo "rig: guest already has sshd, skipping dropbear"
    return 0
  fi
  db="$(vm_dropbear_static "$arch")" || return 1
  dk="$(vm_host_dropbearkey)" || return 1
  cp -f "$db" "${work}/dropbear"
  chmod 0755 "${work}/dropbear"
  "$dk" -t ed25519 -f "${work}/dropbear_ed25519_host_key" >/dev/null
  # debugfs-on-FUSE cannot create symlinks, so do not rely on .wants/
  # enablement. /etc/rc.local is a regular file; systemd-rc-local-generator
  # (already in the image) turns it into a unit. Daemonize so rc.local exits.
  # Do not write through usr-merge sbin->bin; rm on the symlink deletes the
  # real file. /root is a real directory on every guest we boot.
  cat >"${work}/rc.local" <<'EOF'
#!/usr/bin/env bash
if [ -f /root/dropbear ]; then
  chmod 0755 /root/dropbear 2>/dev/null || true
  /root/dropbear -E -s -p 22 -r /etc/dropbear/dropbear_ed25519_host_key
fi
exit 0
EOF
  cat >"${work}/rig-dropbear-networkd.conf" <<'EOF'
[Service]
ExecStartPost=-/root/dropbear -E -s -p 22 -r /etc/dropbear/dropbear_ed25519_host_key
EOF
  cat >"${work}/rig-dropbear-generator" <<'EOF'
#!/usr/bin/env bash
normal="${1:-/run/systemd/generator}"
mkdir -p "${normal}/sysinit.target.wants"
unit="${normal}/rig-dropbear.service"
cat >"$unit" <<'UNIT'
[Unit]
Description=rig injected dropbear
DefaultDependencies=no

[Service]
ExecStart=/root/dropbear -F -E -s -p 22 -r /etc/dropbear/dropbear_ed25519_host_key
Restart=always
RestartSec=1
UNIT
ln -sf "$unit" "${normal}/sysinit.target.wants/rig-dropbear.service"
EOF
  printf '#!/usr/bin/env bash\nexit 0\n' >"${work}/ssh-generator-noop"
  "$debugfs" -w -R "mkdir /root" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/dropbear" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/systemd/system" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/systemd/system/systemd-networkd.service.d" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/systemd/system-generators" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /usr/lib/systemd/system-generators" "$part" >/dev/null 2>&1 || true
  if ! vm_debugfs_write_file "$debugfs" "$part" "${work}/dropbear" /root/dropbear 0100755; then
    echo "rig: debugfs could not write dropbear" >&2
    return 1
  fi
  vm_debugfs_write_file "$debugfs" "$part" "${work}/dropbear_ed25519_host_key" \
    /etc/dropbear/dropbear_ed25519_host_key 0100600 || true
  vm_debugfs_write_file "$debugfs" "$part" "${work}/rc.local" /etc/rc.local 0100755 || true
  vm_debugfs_write_file "$debugfs" "$part" "${work}/rig-dropbear-networkd.conf" \
    /etc/systemd/system/systemd-networkd.service.d/rig-dropbear.conf || true
  vm_debugfs_write_file "$debugfs" "$part" "${work}/rig-dropbear-generator" \
    /etc/systemd/system-generators/rig-dropbear 0100755 || true
  # /etc generators do not replace /usr/lib ones; systemd runs both.
  vm_debugfs_write_file "$debugfs" "$part" "${work}/ssh-generator-noop" \
    /usr/lib/systemd/system-generators/systemd-ssh-generator 0100755 || true
  vm_debugfs_write_file "$debugfs" "$part" "${work}/ssh-generator-noop" \
    /etc/systemd/system-generators/systemd-ssh-generator 0100755 || true
  echo "rig: injected static dropbear (sshd is missing on this image)"
}

# Injected dropbear only has root authorized_keys. Guests with sshd also
# get that key. Always log in as root.
vm_ssh_user_for() {
  if [ -n "${RIG_VM_SSH_USER:-}" ]; then
    printf '%s\n' "$RIG_VM_SSH_USER"
    return 0
  fi
  printf 'root\n'
}

vm_needs_disk_inject() {
  case "$1" in
    nixos | gentoo) return 0 ;;
    *) return 1 ;;
  esac
}

vm_debugfs_bin() {
  if command -v debugfs >/dev/null 2>&1; then
    command -v debugfs
    return 0
  fi
  local f
  for f in /nix/store/*e2fsprogs*-bin/bin/debugfs; do
    if [ -x "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  echo "rig: need debugfs (e2fsprogs) to inject SSH into non-cloud images" >&2
  return 1
}

# Print "<offset-bytes> <size-bytes>" for the largest non-ESP GPT partition.
vm_gpt_linux_part() {
  python3 - "$1" <<'PY'
import json, sys
path = sys.argv[1]
with open(path, encoding="utf-8") as fh:
    table = json.load(fh)["partitiontable"]
sector = int(table.get("sectorsize") or 512)
esp = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
linux = [p for p in table["partitions"] if str(p.get("type", "")).upper() != esp]
if not linux:
    raise SystemExit("no linux gpt partition")
part = max(linux, key=lambda p: int(p["size"]))
print(int(part["start"]) * sector, int(part["size"]) * sector)
PY
}

vm_qsd_stop() {
  local pidfile="$1"
  local mount="$2"
  local pid=""
  if [ -f "$pidfile" ]; then
    pid="$(cat "$pidfile" 2>/dev/null || true)"
  fi
  if [ -n "$pid" ]; then
    kill "$pid" >/dev/null 2>&1 || true
    wait "$pid" 2>/dev/null || true
  fi
  if [ -n "$mount" ]; then
    fusermount3 -u "$mount" >/dev/null 2>&1 || fusermount -u "$mount" >/dev/null 2>&1 || true
  fi
}

# NixOS/Gentoo have no cloud-init. Write root authorized_keys and a
# systemd-networkd file that matches qemu's enp0s2 (images pin enp5s0).
vm_inject_guest_access() {
  local overlay="$1"
  local pubkey_file="$2"
  local arch="${3:-}"
  local work debugfs raw part start size pidfile
  vm_need_cmd qemu-storage-daemon
  vm_need_cmd sfdisk
  vm_need_cmd python3
  debugfs="$(vm_debugfs_bin)"
  work="$(mktemp -d /tmp/rig-inject-XXXXXX)"
  raw="${work}/disk.raw"
  part="${work}/part.img"
  pidfile="${work}/qsd.pid"
  touch "$raw"
  if ! qemu-storage-daemon \
    --blockdev "driver=file,filename=${overlay},node-name=file" \
    --blockdev "driver=qcow2,file=file,node-name=disk" \
    --export "type=fuse,id=exp,node-name=disk,mountpoint=${raw},writable=on" \
    --pidfile "$pidfile" \
    --daemonize; then
    echo "rig: qemu-storage-daemon failed to export ${overlay}" >&2
    rm -rf "$work"
    return 1
  fi
  if ! sfdisk -J "$raw" >"${work}/gpt.json"; then
    vm_qsd_stop "$pidfile" "$raw"
    rm -rf "$work"
    return 1
  fi
  vm_qsd_stop "$pidfile" "$raw"
  read -r start size < <(vm_gpt_linux_part "${work}/gpt.json")
  if [ -z "$start" ] || [ -z "$size" ]; then
    echo "rig: could not find a linux partition in ${overlay}" >&2
    rm -rf "$work"
    return 1
  fi
  touch "$part"
  if ! qemu-storage-daemon \
    --blockdev "driver=file,filename=${overlay},node-name=file" \
    --blockdev "driver=qcow2,file=file,node-name=disk" \
    --blockdev "driver=raw,file=disk,offset=${start},size=${size},node-name=part" \
    --export "type=fuse,id=exp,node-name=part,mountpoint=${part},writable=on" \
    --pidfile "$pidfile" \
    --daemonize; then
    echo "rig: qemu-storage-daemon failed to export linux partition" >&2
    rm -rf "$work"
    return 1
  fi
  cat >"${work}/20-rig.network" <<'EOF'
[Match]
Name=en*

[Network]
DHCP=no
Address=10.0.2.15/24
Gateway=10.0.2.2
DNS=10.0.2.3
EOF
  cat >"${work}/rig.nmconnection" <<'EOF'
[connection]
id=rig-qemu
type=ethernet
autoconnect=true

[ipv4]
method=manual
address1=10.0.2.15/24,10.0.2.2
dns=10.0.2.3

[ipv6]
method=disabled
EOF
  cat >"${work}/rig-net.start" <<'EOF'
#!/usr/bin/env bash
for n in /sys/class/net/en* /sys/class/net/eth*; do
  [ -e "$n" ] || continue
  d=$(basename "$n")
  ip link set "$d" up
  ip addr add 10.0.2.15/24 dev "$d" 2>/dev/null || true
  ip route replace default via 10.0.2.2 dev "$d" 2>/dev/null || true
done
rm -f /etc/resolv.conf
printf 'nameserver 10.0.2.3\n' >/etc/resolv.conf
rc-service sshd start 2>/dev/null || rc-update add sshd default 2>/dev/null || true
exit 0
EOF
  "$debugfs" -w -R "mkdir /root/.ssh" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/systemd/network" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/local.d" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/NetworkManager" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/NetworkManager/system-connections" "$part" >/dev/null 2>&1 || true
  if ! "$debugfs" -w -R "write ${pubkey_file} /root/.ssh/authorized_keys" "$part" >/dev/null; then
    echo "rig: debugfs could not write authorized_keys" >&2
    vm_qsd_stop "$pidfile" "$part"
    rm -rf "$work"
    return 1
  fi
  "$debugfs" -w -R "sif /root/.ssh mode 040700" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "sif /root/.ssh/authorized_keys mode 0100600" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "write ${work}/20-rig.network /etc/systemd/network/20-rig.network" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "write ${work}/rig.nmconnection /etc/NetworkManager/system-connections/rig.nmconnection" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "sif /etc/NetworkManager/system-connections/rig.nmconnection mode 0100600" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "write ${work}/rig-net.start /etc/local.d/rig-net.start" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "sif /etc/local.d/rig-net.start mode 0100755" "$part" >/dev/null 2>&1 || true
  ssh-keygen -q -t ed25519 -f "${work}/ssh_host_ed25519_key" -N ""
  printf 'HostKey /etc/ssh/ssh_host_ed25519_key\nPermitRootLogin prohibit-password\nPasswordAuthentication no\nPubkeyAuthentication yes\n' >"${work}/99-rig-sshd.conf"
  "$debugfs" -w -R "mkdir /etc/ssh" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "mkdir /etc/ssh/sshd_config.d" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "write ${work}/ssh_host_ed25519_key /etc/ssh/ssh_host_ed25519_key" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "write ${work}/ssh_host_ed25519_key.pub /etc/ssh/ssh_host_ed25519_key.pub" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "sif /etc/ssh/ssh_host_ed25519_key mode 0100600" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "write ${work}/99-rig-sshd.conf /etc/ssh/sshd_config.d/99-rig.conf" "$part" >/dev/null 2>&1 || true
  "$debugfs" -R "dump /etc/machine-id ${work}/machine-id" "$part" >/dev/null 2>&1 || true
  mid=""
  if [ -s "${work}/machine-id" ]; then
    mid="$(tr -d ' \n\r' < "${work}/machine-id" || true)"
  fi
  if [ -z "$mid" ] || [ "$mid" = uninitialized ]; then
    python3 -c 'import uuid; print(uuid.uuid4().hex)' >"${work}/machine-id-new"
    "$debugfs" -w -R "rm /etc/machine-id" "$part" >/dev/null 2>&1 || true
    if "$debugfs" -w -R "write ${work}/machine-id-new /etc/machine-id" "$part" >/dev/null; then
      "$debugfs" -w -R "sif /etc/machine-id mode 0100444" "$part" >/dev/null 2>&1 || true
      echo "rig: wrote /etc/machine-id so systemd-firstboot will not block serial"
    else
      echo "rig: debugfs could not replace uninitialized /etc/machine-id" >&2
    fi
  fi
  if ! vm_inject_dropbear "$debugfs" "$part" "$work" "$arch"; then
    vm_qsd_stop "$pidfile" "$part"
    rm -rf "$work"
    return 1
  fi
  "$debugfs" -w -R "symlink /etc/init.d/sshd /etc/runlevels/default/sshd" "$part" >/dev/null 2>&1 || true
  "$debugfs" -w -R "symlink /etc/init.d/local /etc/runlevels/default/local" "$part" >/dev/null 2>&1 || true
  "$debugfs" -R "dump /etc/shadow ${work}/shadow" "$part" >/dev/null 2>&1 || true
  if [ -s "${work}/shadow" ]; then
    python3 - "${work}/shadow" <<'PY'
from pathlib import Path
import sys
p = Path(sys.argv[1])
out = []
for line in p.read_text(encoding="utf-8", errors="replace").splitlines():
    if line.startswith("root:"):
        parts = line.split(":")
        pw = parts[1] if len(parts) > 1 else "*"
        if pw in {"*", "!", "!!", ""} or pw.startswith("!"):
            # dummy SHA512 hash so OpenSSH does not treat the account as locked
            parts[1] = "$6$rigvm$AtkY0fR4kQ8vN1p2s3u4v5w6x7y8z9a0b1c2d3e4f5g6h7i8j9k0l1m2n3o4p5"
            if len(parts) < 9:
                parts += [""] * (9 - len(parts))
            line = ":".join(parts)
    out.append(line)
p.write_text("\n".join(out) + "\n", encoding="utf-8")
PY
    "$debugfs" -w -R "write ${work}/shadow /etc/shadow" "$part" >/dev/null 2>&1 || true
    "$debugfs" -w -R "sif /etc/shadow mode 0100640" "$part" >/dev/null 2>&1 || true
  fi
  sync
  if ! "$debugfs" -R "stat /root/.ssh/authorized_keys" "$part" >/dev/null; then
    echo "rig: authorized_keys missing after inject" >&2
    vm_qsd_stop "$pidfile" "$part"
    rm -rf "$work"
    return 1
  fi
  vm_qsd_stop "$pidfile" "$part"
  rm -rf "$work"
  echo "rig: injected SSH key and qemu network into overlay"
}

vm_lxc_latest() {
  local relpath="$1"
  local html dates
  html="$(curl -fsSL "${VM_LXC_BASE}/${relpath}/")"
  dates="$(printf '%s\n' "$html" | grep -oE '[0-9]{8}_[0-9]{2}:[0-9]{2}' | sort | tail -n 1)"
  if [ -z "$dates" ]; then
    echo "rig: no dated builds under ${relpath}" >&2
    return 1
  fi
  printf '%s\n' "$dates"
}

vm_disk_url() {
  local guest="$1"
  local arch="$2"
  local relpath date
  relpath="$(vm_lxc_relpath "$guest" "$arch")"
  date="$(vm_lxc_latest "$relpath")"
  printf '%s/%s/%s/disk.qcow2\n' "$VM_LXC_BASE" "$relpath" "$date"
}

vm_guest_bootstrap_script() {
  cat <<'EOF'
set -euo pipefail
export PATH="$HOME/.local/bin:/run/current-system/sw/bin:/usr/sbin:/usr/bin:/sbin:/bin${PATH:+:$PATH}"
if command -v rm >/dev/null 2>&1; then
  rm -f /etc/resolv.conf 2>/dev/null || true
fi
printf 'nameserver 10.0.2.3\n' >/etc/resolv.conf 2>/dev/null || true
if [ -r /proc/sys/kernel/apparmor_restrict_unprivileged_userns ]; then
  if [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" = 1 ]; then
    if [ "$(id -u)" -eq 0 ]; then
      echo 0 >/proc/sys/kernel/apparmor_restrict_unprivileged_userns || true
    else
      sudo -n sysctl -w kernel.apparmor_restrict_unprivileged_userns=0 || true
    fi
  fi
fi
if ! command -v curl >/dev/null 2>&1 || { [ ! -e /etc/ssl/certs/ca-certificates.crt ] && [ ! -e /etc/ssl/certs/ca-bundle.crt ]; }; then
  if command -v apt-get >/dev/null 2>&1; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq curl ca-certificates
  elif command -v dnf >/dev/null 2>&1; then
    dnf install -y curl ca-certificates
  elif command -v pacman >/dev/null 2>&1; then
    pacman -Sy --noconfirm curl ca-certificates
  elif command -v emerge >/dev/null 2>&1; then
    emerge --ask=n net-misc/curl || true
  fi
fi
if ! command -v curl >/dev/null 2>&1; then
  echo "rig: curl is not installed in this guest" >&2
  echo "rig: PATH=$PATH" >&2
  exit 1
fi
EOF
}

vm_guest_smoke_script() {
  local install_url="$1"
  local agent="$2"
  cat <<EOF
set -euo pipefail
export PATH="\$HOME/.local/bin:/run/current-system/sw/bin:/usr/sbin:/usr/bin:/sbin:/bin\${PATH:+:\$PATH}"
if command -v rm >/dev/null 2>&1; then
  rm -f /etc/resolv.conf 2>/dev/null || true
fi
printf 'nameserver 10.0.2.3\\n' >/etc/resolv.conf 2>/dev/null || true
if [ -f /tmp/rig-install.sh ]; then
  bash /tmp/rig-install.sh
else
  curl -fsSL ${install_url} | bash
fi
export PATH="\$HOME/.local/bin:\$PATH"
hash -r
if [ -x /tmp/rig-local ]; then
  cp /tmp/rig-local "\$HOME/.local/bin/rig"
  chmod 0755 "\$HOME/.local/bin/rig"
fi
if [ -f /tmp/rig-install.sh ]; then
  RIG_INSTALL_SOURCED=1
  # shellcheck disable=SC1091
  source /tmp/rig-install.sh
  rig_wrap_fhs_if_needed "\$HOME/.local/bin/rig"
fi
export PATH="\$HOME/.local/bin:\$PATH"
hash -r
command -v rig >/dev/null
echo "rig: running rig version"
rig version
rig pull ${agent}
if ! rig session create --agent ${agent%%@*} --workdir-persistent smoke --prompt ping; then
  echo "rig: session create failed; runtime.log:" >&2
  tail -n 80 "\$HOME/.config/rig/runtime.log" 2>/dev/null || true
  exit 1
fi
rig session list
EOF
}

vm_aavmf() {
  local f
  for f in \
    "${RIG_VM_AAVMF:-}" \
    /usr/share/AAVMF/AAVMF_CODE.fd \
    /usr/share/qemu-efi-aarch64/QEMU_EFI.fd \
    /usr/share/edk2/aarch64/QEMU_EFI.fd \
    /run/current-system/sw/share/qemu/edk2-aarch64-code.fd; do
    if [ -n "$f" ] && [ -r "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  echo "rig: no AAVMF/QEMU EFI for aarch64 (set RIG_VM_AAVMF)" >&2
  return 1
}

vm_ovmf() {
  local f
  for f in \
    "${RIG_VM_OVMF:-}" \
    /usr/share/OVMF/OVMF_CODE.fd \
    /usr/share/OVMF/OVMF_CODE_4M.fd \
    /run/current-system/sw/share/qemu/edk2-x86_64-code.fd; do
    if [ -n "$f" ] && [ -r "$f" ]; then
      printf '%s\n' "$f"
      return 0
    fi
  done
  echo "rig: no OVMF firmware for x86_64 (set RIG_VM_OVMF)" >&2
  return 1
}

vm_write_seed() {
  local dir="$1"
  local hostname="$2"
  local pubkey="$3"
  mkdir -p "$dir"
  printf 'instance-id: %s\nlocal-hostname: %s\n' "$hostname" "$hostname" >"${dir}/meta-data"
  cat >"${dir}/network-config" <<'EOF'
version: 2
ethernets:
  id0:
    match:
      name: "en*"
    dhcp4: true
EOF
  cat >"${dir}/user-data" <<EOF
#cloud-config
# Incus images disable cloud-init networking (Incus attaches NICs).
# Force DHCP on qemu user-net so hostfwd SSH works. Do this in bootcmd
# so wait-online cannot stall the guest before dropbear or sshd listens.
# Ubuntu 26.04 sshd@.service passes AuthorizedKeysFile via systemd
# credentials, which hides ~/.ssh/authorized_keys for non-root.
# OpenSSH refuses pubkey for locked accounts (leading '!' in shadow);
# hashed_passwd "*" with lock_passwd false is "no password", not locked.
write_files:
  - path: /etc/netplan/99-rig-dhcp.yaml
    permissions: "0644"
    content: |
      network:
        version: 2
        ethernets:
          id0:
            match:
              name: "en*"
            dhcp4: true
  - path: /etc/systemd/network/20-rig-dhcp.network
    permissions: "0644"
    content: |
      [Match]
      Name=en*
      [Network]
      DNS=10.0.2.3
      Address=10.0.2.15/24
      Gateway=10.0.2.2
  - path: /etc/systemd/system/sshd@.service.d/99-rig.conf
    permissions: "0644"
    content: |
      [Service]
      ExecStart=
      ExecStart=/usr/sbin/sshd -i
  - path: /etc/systemd/system/ssh@.service.d/99-rig.conf
    permissions: "0644"
    content: |
      [Service]
      ExecStart=
      ExecStart=/usr/sbin/sshd -i
  - path: /run/systemd/system/systemd-networkd-wait-online.service.d/99-rig.conf
    permissions: "0644"
    content: |
      [Service]
      ExecStart=
      ExecStart=/bin/true
  - path: /run/systemd/system/NetworkManager-wait-online.service.d/99-rig.conf
    permissions: "0644"
    content: |
      [Service]
      ExecStart=
      ExecStart=/bin/true
bootcmd:
  - [ sh, -c, "for d in /dev/console /dev/ttyAMA0 /dev/ttyS0; do [ -c \$d ] || continue; exec >\$d 2>&1; break; done; echo '=== rig bootcmd ==='; mkdir -p /run/systemd/system/systemd-networkd-wait-online.service.d /run/systemd/system/NetworkManager-wait-online.service.d; printf '[Service]\\nExecStart=\\nExecStart=/bin/true\\n' >/run/systemd/system/systemd-networkd-wait-online.service.d/99-rig.conf; printf '[Service]\\nExecStart=\\nExecStart=/bin/true\\n' >/run/systemd/system/NetworkManager-wait-online.service.d/99-rig.conf; systemctl daemon-reload 2>/dev/null || true; systemctl mask --now --runtime systemd-networkd-wait-online.service systemd-networkd-wait-online.any.service NetworkManager-wait-online.service 2>/dev/null || true; i=0; while [ \$i -lt 40 ]; do for n in /sys/class/net/en* /sys/class/net/eth*; do [ -e \"\$n\" ] || continue; d=\$(basename \$n); ip link set \$d up; ip addr add 10.0.2.15/24 dev \$d 2>/dev/null || true; ip route replace default via 10.0.2.2 dev \$d 2>/dev/null || true; done; ip -4 addr show | grep -q 10.0.2.15 && break; i=\$((i+1)); sleep 0.5; done; rm -f /etc/resolv.conf; printf 'nameserver 10.0.2.3\\n' >/etc/resolv.conf; ip -br addr || true; cat /etc/resolv.conf; chmod 0755 /root/dropbear 2>/dev/null || true; [ -f /root/dropbear ] && /root/dropbear -E -s -p 22 -r /etc/dropbear/dropbear_ed25519_host_key; echo '=== end bootcmd ==='" ]
users:
  - name: ${VM_SSH_USER:-rig}
    sudo: ALL=(ALL) NOPASSWD:ALL
    groups: sudo,wheel
    lock_passwd: false
    hashed_passwd: "*"
    ssh_authorized_keys:
      - ${pubkey}
    shell: /bin/bash
ssh_pwauth: false
package_update: false
packages:
  - curl
  - ca-certificates
runcmd:
  - [ sh, -c, "netplan apply 2>/dev/null || true" ]
  - [ sh, -c, "for n in /sys/class/net/en* /sys/class/net/eth*; do [ -e \"\$n\" ] || continue; d=\$(basename \$n); ip link set \$d up; ip addr add 10.0.2.15/24 dev \$d 2>/dev/null || true; ip route replace default via 10.0.2.2 dev \$d 2>/dev/null || true; done; rm -f /etc/resolv.conf; printf 'nameserver 10.0.2.3\\n' >/etc/resolv.conf" ]
  - [ sh, -c, "passwd -u ${VM_SSH_USER:-rig} 2>/dev/null || usermod -U ${VM_SSH_USER:-rig} 2>/dev/null || true" ]
  - [ sh, -c, "for d in /dev/console /dev/ttyAMA0 /dev/ttyS0; do [ -c \$d ] || continue; exec >\$d 2>&1; break; done; echo '=== rig guest ==='; ip -br addr || true; ss -lnt || true; cat /etc/resolv.conf || true; getent passwd ${VM_SSH_USER:-rig} || true; passwd -S ${VM_SSH_USER:-rig} || true; command -v sshd || true; ls -la /home/${VM_SSH_USER:-rig}/.ssh || true; echo '=== end ==='" ]
EOF
}

vm_make_cidata() {
  local dir="$1"
  local iso="$2"
  if command -v cloud-localds >/dev/null 2>&1; then
    cloud-localds "$iso" "${dir}/user-data" "${dir}/meta-data"
    return 0
  fi
  if command -v xorriso >/dev/null 2>&1; then
    xorriso -as mkisofs -o "$iso" -V cidata -joliet -rock "$dir" >/dev/null 2>&1
    return 0
  fi
  if command -v genisoimage >/dev/null 2>&1; then
    genisoimage -output "$iso" -volid cidata -joliet -rock "$dir" >/dev/null 2>&1
    return 0
  fi
  if command -v mkisofs >/dev/null 2>&1; then
    mkisofs -output "$iso" -volid cidata -joliet -rock "$dir" >/dev/null 2>&1
    return 0
  fi
  echo "rig: need cloud-localds, xorriso, genisoimage, or mkisofs" >&2
  return 1
}

vm_download() {
  local url="$1"
  local dest="$2"
  if [ -s "$dest" ]; then
    echo "rig: using cached $(basename "$dest")"
    return 0
  fi
  mkdir -p "$(dirname "$dest")"
  local tmp="${dest}.part"
  echo "rig: downloading ${url}"
  curl -fL --retry 5 --retry-delay 2 -o "$tmp" "$url"
  mv "$tmp" "$dest"
}

vm_qemu_ssh() {
  local port="$1"
  shift
  ssh -i "${VM_QEMU_WORKDIR}/id_ed25519" \
    -o IdentitiesOnly=yes \
    -o BatchMode=yes \
    -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o ConnectTimeout=2 \
    -o ServerAliveInterval=30 \
    -o ServerAliveCountMax=120 \
    -o LogLevel=ERROR \
    -p "$port" \
    "${VM_SSH_USER}@127.0.0.1" \
    "$@"
}

# Nixpkgs dropbear is built with SFTPSERVER_PATH=/run/current-system/sw/...
# which does not exist on Ubuntu/Debian. Legacy SCP (-O) or a cat pipe.
vm_qemu_push() {
  local port="$1"
  local src="$2"
  local dest="$3"
  if scp -O -i "${VM_QEMU_WORKDIR}/id_ed25519" \
    -o IdentitiesOnly=yes \
    -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR \
    -P "$port" \
    "$src" "${VM_SSH_USER}@127.0.0.1:${dest}"; then
    return 0
  fi
  ssh -i "${VM_QEMU_WORKDIR}/id_ed25519" \
    -o IdentitiesOnly=yes \
    -o BatchMode=yes \
    -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o ConnectTimeout=10 \
    -o LogLevel=ERROR \
    -p "$port" \
    "${VM_SSH_USER}@127.0.0.1" \
    "cat >$(printf '%q' "$dest")" <"$src"
}

# ok | auth | wait — auth means sshd answered and rejected us (do not keep polling).
vm_ssh_err_kind() {
  case "$1" in
    "") printf 'ok\n' ;;
    *"Permission denied"*|*"Too many authentication"*) printf 'auth\n' ;;
    *) printf 'wait\n' ;;
  esac
}

vm_wait_ssh() {
  local port="$1"
  local tries="${2:-180}"
  local serial="${3:-}"
  local sleep_for="${VM_SSH_WAIT_SLEEP:-1}"
  local i err kind last="" serial_pos=0 sz
  echo "rig: waiting for SSH ${VM_SSH_USER}@127.0.0.1:${port}"
  if [ -n "$serial" ]; then
    echo "rig: serial ${serial}"
  fi
  for i in $(seq 1 "$tries"); do
    if err="$(vm_qemu_ssh "$port" true 2>&1)"; then
      echo "rig: SSH is up (${i}/${tries})"
      return 0
    fi
    kind="$(vm_ssh_err_kind "$err")"
    if [ "$kind" = auth ]; then
      echo "rig: SSH rejected the key after ${i} attempt(s)" >&2
      echo "$err" >&2
      if [ -n "$serial" ]; then
        echo "rig: serial ${serial}" >&2
      fi
      return 1
    fi
    if [ "$err" != "$last" ] || [ $((i % 5)) -eq 1 ]; then
      echo "rig: SSH wait ${i}/${tries}  ${err:-no output}"
      last="$err"
      if [ -n "$serial" ] && [ -s "$serial" ]; then
        sz="$(wc -c < "$serial" | tr -d ' ')"
        if [ "$sz" -gt "$serial_pos" ]; then
          tail -c +"$((serial_pos + 1))" "$serial" | grep -aE 'cloud-init\[|login:|=== rig|ci-info: \| enp|Finished|Hit:|Err:' | sed 's/^/rig:   /' || true
          serial_pos="$sz"
        fi
      fi
    fi
    sleep "$sleep_for"
  done
  echo "rig: SSH on 127.0.0.1:${port} never came up" >&2
  return 1
}

vm_ssh_tries() {
  if [ "$(vm_accel "$1")" = tcg ]; then
    printf '%s\n' "${VM_SSH_TRIES_TCG:-900}"
  else
    printf '%s\n' "${VM_SSH_TRIES:-180}"
  fi
}

vm_launch_qemu() {
  local guest="$1"
  local arch="$2"
  local name relpath date url base overlay seed work port firmware qemu_bin accel cpu_arg
  name="$(vm_instance_name "$guest" "$arch")"
  relpath="$(vm_lxc_relpath "$guest" "$arch")"
  date="$(vm_lxc_latest "$relpath")"
  url="${VM_LXC_BASE}/${relpath}/${date}/disk.qcow2"
  base="$(vm_cached_disk "$guest" "$arch" "$relpath" "$date")"
  vm_download "$url" "$base"

  work="${VM_QEMU_WORKDIR}/${name}"
  seed_dir="${work}/seed"
  mkdir -p "$work" "$seed_dir"
  overlay="${work}/disk.overlay.qcow2"
  seed="${work}/cidata.iso"
  port=$((22000 + ${#VM_QEMU_PIDS[@]}))

  qemu-img create -f qcow2 -F qcow2 -b "$base" "$overlay" >/dev/null
  qemu-img resize "$overlay" 20G >/dev/null

  VM_SSH_USER="$(vm_ssh_user_for "$guest" "$arch")"
  # Every Incus image needs qemu slirp (10.0.2.15 / DNS 10.0.2.3) before
  # systemd-networkd-wait-online. NixOS/Gentoo also get root SSH keys.
  vm_inject_guest_access "$overlay" "${VM_QEMU_WORKDIR}/id_ed25519.pub" "$arch"

  vm_write_seed "$seed_dir" "$name" "$(cat "${VM_QEMU_WORKDIR}/id_ed25519.pub")"
  vm_make_cidata "$seed_dir" "$seed"

  accel="$(vm_accel "$arch")"
  if [ "$accel" = "kvm" ] && [ ! -r /dev/kvm ]; then
    echo "rig: /dev/kvm missing, falling back to tcg"
    accel="tcg"
  fi
  qemu_bin="$(vm_qemu_bin "$arch")" || return 1
  if [ "$arch" = "aarch64" ]; then
    firmware="$(vm_aavmf)" || return 1
    if [ "$accel" = "kvm" ]; then
      cpu_arg="host"
    else
      # TCG -cpu max enables SVE and other features that crash guest sshd (kex reset).
      cpu_arg="cortex-a72"
    fi
    qemu_args=(
      -machine virt
      -cpu "$cpu_arg"
      -bios "$firmware"
    )
  else
    firmware="$(vm_ovmf)" || return 1
    if [ "$accel" = "kvm" ]; then
      cpu_arg="host"
    else
      cpu_arg="max"
    fi
    qemu_args=(
      -machine q35
      -cpu "$cpu_arg"
      -drive if=pflash,format=raw,readonly=on,file="$firmware"
    )
  fi
  vm_need_cmd qemu-img || return 1

  echo "==> ${name}  qemu-${accel}  ${relpath}/${date}/disk.qcow2"
  if ! "$qemu_bin" \
    "${qemu_args[@]}" \
    -accel "$accel" \
    -smp 2 \
    -m 4096 \
    -display none \
    -serial file:"${work}/serial.log" \
    -drive "file=${overlay},if=virtio,format=qcow2" \
    -drive "file=${seed},if=virtio,format=raw,readonly=on" \
    -device virtio-net-pci,netdev=n0 \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:${port}-:22" \
    -pidfile "${work}/qemu.pid" \
    -daemonize; then
    echo "rig: ${qemu_bin} failed to start" >&2
    return 1
  fi
  if [ ! -s "${work}/qemu.pid" ]; then
    echo "rig: ${qemu_bin} did not write a pidfile" >&2
    return 1
  fi

  VM_QEMU_PIDS+=("$(cat "${work}/qemu.pid")")
  VM_QEMU_OVERLAYS+=("$overlay")
  VM_QEMU_SEEDS+=("$seed")
  echo "rig: pid $(cat "${work}/qemu.pid")  ssh ${VM_SSH_USER}@127.0.0.1:${port}  serial ${work}/serial.log"

  local ok=0 wrap
  wrap="sudo -n bash -lc"
  if vm_wait_ssh "$port" "$(vm_ssh_tries "$arch")" "${work}/serial.log"; then
    if vm_qemu_ssh "$port" "test \$(id -u) -eq 0"; then
      wrap="bash -lc"
    fi
    if vm_qemu_ssh "$port" "$wrap $(printf '%q' "$(vm_guest_bootstrap_script)")"; then
      vm_qemu_push "$port" \
        "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/install.sh" \
        /tmp/rig-install.sh
      if [ -n "$VM_BINARY" ]; then
        vm_qemu_push "$port" "$VM_BINARY" /tmp/rig-local
      fi
      if vm_qemu_ssh "$port" "$wrap $(printf '%q' "$(vm_guest_smoke_script "$VM_INSTALL_URL" "$VM_AGENT")")"; then
        ok=1
      fi
    fi
  else
    echo "rig: serial log ${work}/serial.log" >&2
  fi
  vm_teardown_qemu "$overlay" "$(cat "${work}/qemu.pid" 2>/dev/null || true)"
  [ "$ok" = 1 ]
}

vm_teardown_qemu() {
  local overlay="$1"
  local pid="${2:-}"
  local i
  if [ "$VM_KEEP" = 1 ]; then
    return 0
  fi
  if [ -n "$pid" ]; then
    kill "$pid" >/dev/null 2>&1 || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -f "$overlay"
  for i in "${!VM_QEMU_PIDS[@]}"; do
    if [ "${VM_QEMU_PIDS[$i]}" = "$pid" ]; then
      unset "VM_QEMU_PIDS[$i]"
    fi
  done
  for i in "${!VM_QEMU_OVERLAYS[@]}"; do
    if [ "${VM_QEMU_OVERLAYS[$i]}" = "$overlay" ]; then
      unset "VM_QEMU_OVERLAYS[$i]"
    fi
  done
  echo "rig: stopped qemu $(basename "$(dirname "$overlay")")"
}

vm_install_traps() {
  trap vm_cleanup EXIT
  trap vm_on_interrupt INT TERM
}

vm_on_interrupt() {
  echo "rig: interrupted — removing guest data" >&2
  vm_cleanup
  trap - EXIT INT TERM
  exit 130
}

vm_cleanup() {
  local pid overlay seed work
  local -a pids=()
  if [ "$VM_KEEP" = 1 ]; then
    echo "rig: --keep, leaving instances"
    return 0
  fi
  if [ "${VM_CLEANING:-0}" = 1 ]; then
    return 0
  fi
  VM_CLEANING=1

  for pid in "${VM_QEMU_PIDS[@]+"${VM_QEMU_PIDS[@]}"}"; do
    [ -n "$pid" ] || continue
    pids+=("$pid")
  done
  work="${VM_QEMU_WORKDIR:-}"
  if [ -n "$work" ]; then
    for pidfile in "$work"/*/qemu.pid; do
      [ -f "$pidfile" ] || continue
      pid="$(cat "$pidfile" 2>/dev/null || true)"
      [ -n "$pid" ] && pids+=("$pid")
    done
  fi

  echo "rig: removing guest data"
  for overlay in "${VM_QEMU_OVERLAYS[@]+"${VM_QEMU_OVERLAYS[@]}"}"; do
    [ -n "$overlay" ] || continue
    rm -f "$overlay"
  done
  for seed in "${VM_QEMU_SEEDS[@]+"${VM_QEMU_SEEDS[@]}"}"; do
    [ -n "$seed" ] || continue
    rm -f "$seed"
  done
  if [ -n "$work" ]; then
    rm -rf "$work"
  fi

  for pid in "${pids[@]}"; do
    [ -n "$pid" ] || continue
    kill "$pid" >/dev/null 2>&1 || true
  done
}

vm_run() {
  local guest arch key url
  declare -A seen_fp=()

  vm_parse_args "$@"
  if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    return 0
  fi

  vm_install_traps

  vm_need_cmd curl
  vm_need_cmd ssh
  vm_need_cmd ssh-keygen
  vm_need_cmd qemu-img

  VM_QEMU_WORKDIR="$(mktemp -d /tmp/rig-vm-XXXXXX)"
  ssh-keygen -t ed25519 -N "" -f "${VM_QEMU_WORKDIR}/id_ed25519" >/dev/null

  local failures=0
  for guest in "${VM_SELECTED[@]}"; do
    if ! vm_arches_for "$guest" >/dev/null; then
      echo "rig: unknown guest ${guest}" >&2
      return 2
    fi
    while IFS= read -r arch; do
      [ -n "$arch" ] || continue
      key="$(vm_lxc_relpath "$guest" "$arch")"
      if [ -n "${seen_fp[$key]:-}" ]; then
        echo "==> $(vm_instance_name "$guest" "$arch")  skip (same image as ${seen_fp[$key]})"
        continue
      fi
      seen_fp[$key]="${guest}/${arch}"
      if ! vm_launch_qemu "$guest" "$arch"; then
        echo "FAIL ${guest} ${arch}"
        failures=$((failures + 1))
        continue
      fi
      echo "OK  ${guest} ${arch}"
    done < <(vm_selected_arches_for "$guest")
  done

  if [ "$failures" -gt 0 ]; then
    echo "rig: ${failures} guest(s) failed"
    return 1
  fi
  echo "rig: all selected guests passed"
}

if [ "${RIG_VM_TEST_SOURCED:-}" = 1 ]; then
  return 0 2>/dev/null || exit 0
fi

vm_run "$@"
