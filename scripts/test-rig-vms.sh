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
#   bash scripts/test-rig-vms.sh --only ubuntu-lts,debian --arch x86_64
#   bash scripts/test-rig-vms.sh --binary dist/rig-linux-x64 --keep
if [ "${RIG_VM_TEST_SOURCED:-}" != 1 ]; then
  set -euo pipefail
fi

VM_GUESTS=(
  ubuntu-latest
  ubuntu-lts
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
VM_AGENT="${RIG_VM_AGENT:-agency-tester@latest}"
VM_INSTALL_URL="${RIG_VM_INSTALL_URL:-https://rig.slopkit.dev/install.sh}"
VM_SSH_USER="${RIG_VM_SSH_USER:-rig}"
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
    ubuntu-latest | ubuntu-lts | debian | fedora | nixos)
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
    ubuntu-latest | ubuntu-lts) printf '%s\n' "ubuntu/resolute/${cpu}/cloud" ;;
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

  --only ubuntu-lts,debian   Subset of guests
  --arch x86_64|aarch64       Default: both (KVM if native, else TCG)
  --binary PATH              Push this rig over install.sh's download
  --agent name@tag          Default: agency-tester@latest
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
export PATH="$HOME/.local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
if [ -r /proc/sys/kernel/apparmor_restrict_unprivileged_userns ]; then
  if [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" = 1 ]; then
    if [ "$(id -u)" -eq 0 ]; then
      echo 0 >/proc/sys/kernel/apparmor_restrict_unprivileged_userns || true
    else
      sudo -n sysctl -w kernel.apparmor_restrict_unprivileged_userns=0 || true
    fi
  fi
fi
if ! command -v curl >/dev/null 2>&1; then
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
  exit 1
fi
EOF
}

vm_guest_smoke_script() {
  local install_url="$1"
  local agent="$2"
  cat <<EOF
set -euo pipefail
export PATH="\$HOME/.local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
curl -fsSL ${install_url} | bash
export PATH="\$HOME/.local/bin:\$PATH"
hash -r
if [ -x /tmp/rig-local ]; then
  cp /tmp/rig-local "\$HOME/.local/bin/rig"
  chmod 0755 "\$HOME/.local/bin/rig"
fi
command -v rig >/dev/null
rig version
rig pull ${agent}
rig session create --agent ${agent%%@*} --workdir-persistent smoke --prompt ping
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
# Force DHCP on qemu user-net so hostfwd SSH works.
# Ubuntu 26.04 sshd@.service passes AuthorizedKeysFile via systemd
# credentials, which hides ~/.ssh/authorized_keys for non-root.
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
users:
  - name: ${VM_SSH_USER}
    sudo: ALL=(ALL) NOPASSWD:ALL
    groups: sudo,wheel
    lock_passwd: false
    ssh_authorized_keys:
      - ${pubkey}
    shell: /bin/bash
ssh_pwauth: false
package_update: false
packages:
  - openssh-server
runcmd:
  - [ sh, -c, "netplan apply 2>/dev/null || true" ]
  - [ sh, -c, "for n in /sys/class/net/en*; do [ -e \"\$n\" ] || continue; ip link set \$(basename \$n) up; done; command -v dhclient >/dev/null && dhclient -1 || true" ]
  - [ systemctl, daemon-reload ]
  - [ sh, -c, "systemctl restart ssh.socket 2>/dev/null || true; systemctl restart sshd.socket 2>/dev/null || true; systemctl try-restart ssh 2>/dev/null || true; systemctl try-restart sshd 2>/dev/null || true" ]
  - [ sh, -c, "exec >/dev/ttyS0 2>&1; echo '=== rig guest ==='; ip -br addr || true; ss -lnt || true; getent passwd ${VM_SSH_USER} || true; ls -la /home/${VM_SSH_USER}/.ssh || true; echo '=== end ==='" ]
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
    -o LogLevel=ERROR \
    -p "$port" \
    "${VM_SSH_USER}@127.0.0.1" \
    "$@"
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
  local i err kind last=""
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
        grep -aE 'cloud-init\[|login:|=== rig|ci-info: \| enp|Finished' "$serial" 2>/dev/null | tail -n 2 | sed 's/^/rig:   /'
      fi
    fi
    sleep "$sleep_for"
  done
  echo "rig: SSH on 127.0.0.1:${port} never came up" >&2
  return 1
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

  vm_write_seed "$seed_dir" "$name" "$(cat "${VM_QEMU_WORKDIR}/id_ed25519.pub")"
  vm_make_cidata "$seed_dir" "$seed"

  accel="$(vm_accel "$arch")"
  if [ "$accel" = "kvm" ] && [ ! -r /dev/kvm ]; then
    echo "rig: /dev/kvm missing, falling back to tcg"
    accel="tcg"
  fi
  if [ "$arch" = "aarch64" ]; then
    qemu_bin="qemu-system-aarch64"
    firmware="$(vm_aavmf)"
    if [ "$accel" = "kvm" ]; then
      cpu_arg="host"
    else
      cpu_arg="max"
    fi
    qemu_args=(
      -machine virt
      -cpu "$cpu_arg"
      -bios "$firmware"
    )
  else
    qemu_bin="qemu-system-x86_64"
    firmware="$(vm_ovmf)"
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
  vm_need_cmd "$qemu_bin"
  vm_need_cmd qemu-img

  echo "==> ${name}  qemu-${accel}  ${relpath}/${date}/disk.qcow2"
  "$qemu_bin" \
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
    -daemonize

  VM_QEMU_PIDS+=("$(cat "${work}/qemu.pid")")
  VM_QEMU_OVERLAYS+=("$overlay")
  VM_QEMU_SEEDS+=("$seed")
  echo "rig: pid $(cat "${work}/qemu.pid")  ssh ${VM_SSH_USER}@127.0.0.1:${port}  serial ${work}/serial.log"

  local ok=0 wrap
  wrap="sudo -n bash -lc"
  if vm_wait_ssh "$port" 180 "${work}/serial.log"; then
    if vm_qemu_ssh "$port" "test \$(id -u) -eq 0"; then
      wrap="bash -lc"
    fi
    if vm_qemu_ssh "$port" "$wrap $(printf '%q' "$(vm_guest_bootstrap_script)")"; then
      if [ -n "$VM_BINARY" ]; then
        scp -i "${VM_QEMU_WORKDIR}/id_ed25519" \
          -o IdentitiesOnly=yes \
          -o StrictHostKeyChecking=no \
          -o UserKnownHostsFile=/dev/null \
          -o LogLevel=ERROR \
          -P "$port" \
          "$VM_BINARY" "${VM_SSH_USER}@127.0.0.1:/tmp/rig-local"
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

vm_cleanup() {
  local pid overlay seed
  if [ "$VM_KEEP" = 1 ]; then
    echo "rig: --keep, leaving instances"
    return 0
  fi
  for pid in "${VM_QEMU_PIDS[@]+"${VM_QEMU_PIDS[@]}"}"; do
    [ -n "$pid" ] || continue
    kill "$pid" >/dev/null 2>&1 || true
    wait "$pid" 2>/dev/null || true
  done
  for overlay in "${VM_QEMU_OVERLAYS[@]+"${VM_QEMU_OVERLAYS[@]}"}"; do
    [ -n "$overlay" ] || continue
    rm -f "$overlay"
  done
  for seed in "${VM_QEMU_SEEDS[@]+"${VM_QEMU_SEEDS[@]}"}"; do
    [ -n "$seed" ] || continue
    rm -f "$seed"
  done
  if [ -n "${VM_QEMU_WORKDIR:-}" ]; then
    rm -rf "$VM_QEMU_WORKDIR"
  fi
}

vm_run() {
  local guest arch key url
  declare -A seen_fp=()

  vm_parse_args "$@"
  if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    return 0
  fi

  trap vm_cleanup EXIT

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
