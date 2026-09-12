import { describe, expect, test } from "bun:test";
import { writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../../..");
const SCRIPT = join(ROOT, "scripts/test-rig-vms.sh");

function sourced(expr: string, extraEnv: Record<string, string> = {}): {
  out: string;
  status: number;
  err: string;
} {
  const run = Bun.spawnSync(["bash", "-c", `RIG_VM_TEST_SOURCED=1 source "$1" && ${expr}`, "_", SCRIPT], {
    stdout: "pipe",
    stderr: "pipe",
    env: { ...process.env, ...extraEnv },
  });
  return {
    out: `${run.stdout}`.trim(),
    status: run.exitCode ?? 1,
    err: `${run.stderr}`,
  };
}

describe("test-rig-vms guest catalog", () => {
  test("lists the Linux distros we agreed to boot", () => {
    const { out, status, err } = sourced('printf "%s\\n" "${VM_GUESTS[@]}"');
    expect(status).toBe(0);
    expect(err).toBe("");
    expect(out.split("\n")).toEqual([
      "ubuntu-latest",
      "debian",
      "arch",
      "nixos",
      "fedora",
      "gentoo",
    ]);
  });

  test("names instances with a rig-vm- prefix that includes arch", () => {
    const { out, status } = sourced("vm_instance_name ubuntu-latest x86_64");
    expect(status).toBe(0);
    expect(out).toBe("rig-vm-ubuntu-latest-x86_64");
  });

  test("SSH is always root unless RIG_VM_SSH_USER is set", () => {
    const users = sourced(
      "vm_ssh_user_for ubuntu-latest; echo ---; vm_ssh_user_for debian; echo ---; vm_ssh_user_for arch; echo ---; vm_ssh_user_for fedora; echo ---; vm_ssh_user_for nixos; echo ---; vm_ssh_user_for gentoo",
    );
    expect(users.out.split("\n")).toEqual([
      "root",
      "---",
      "root",
      "---",
      "root",
      "---",
      "root",
      "---",
      "root",
      "---",
      "root",
    ]);
    expect(sourced("vm_needs_disk_inject nixos; echo $?").out).toBe("0");
    expect(sourced("vm_needs_disk_inject ubuntu-latest; echo $?").out).toBe("1");
  });

  test("TCG guests SSH as root because cloud-init is too slow", () => {
    const { out, status } = sourced("vm_ssh_user_for ubuntu-latest aarch64", {
      RIG_VM_HOST_ARCH: "x86_64",
    });
    expect(status).toBe(0);
    expect(out).toBe("root");
  });

  test("runs aarch64 for ubuntu debian fedora nixos, not arch or gentoo", () => {
    const yes = sourced(
      "vm_arches_for ubuntu-latest; echo ---; vm_arches_for debian; echo ---; vm_arches_for fedora; echo ---; vm_arches_for nixos",
    );
    const no = sourced("vm_arches_for arch; echo ---; vm_arches_for gentoo");
    expect(yes.status).toBe(0);
    expect(yes.out.split("\n")).toEqual([
      "x86_64",
      "aarch64",
      "---",
      "x86_64",
      "aarch64",
      "---",
      "x86_64",
      "aarch64",
      "---",
      "x86_64",
      "aarch64",
    ]);
    expect(no.out.split("\n")).toEqual(["x86_64", "---", "x86_64"]);
  });
});

describe("test-rig-vms backends", () => {
  test("uses kvm when the guest arch matches the host", () => {
    const { out, status } = sourced("vm_accel x86_64", { RIG_VM_HOST_ARCH: "x86_64" });
    expect(status).toBe(0);
    expect(out).toBe("kvm");
  });

  test("uses tcg when the guest arch differs from the host", () => {
    const { out, status } = sourced("vm_accel aarch64", { RIG_VM_HOST_ARCH: "x86_64" });
    expect(status).toBe(0);
    expect(out).toBe("tcg");
  });

  test("TCG aarch64 uses cortex-a72 instead of cpu max", async () => {
    const src = await Bun.file(SCRIPT).text();
    expect(src).toContain('cpu_arg="cortex-a72"');
    expect(src).toContain("crash guest sshd");
  });

  test("finds qemu-system-aarch64 even when PATH only has host-cpu qemu", () => {
    const { out, status, err } = sourced("PATH=/usr/bin:/bin vm_qemu_bin aarch64");
    expect(status).toBe(0);
    expect(err).toBe("");
    expect(out).toContain("qemu-system-aarch64");
  });

  test("honors RIG_VM_QEMU_AARCH64", () => {
    const fake = join(tmpdir(), `qemu-aarch64-${process.pid}`);
    writeFileSync(fake, "", { mode: 0o755 });
    const { out, status, err } = sourced("vm_qemu_bin aarch64", { RIG_VM_QEMU_AARCH64: fake });
    expect(status).toBe(0);
    expect(err).toBe("");
    expect(out).toBe(fake);
  });

  test("points at linuxcontainers VM disks, not an Incus daemon", () => {
    const { out, status } = sourced(
      "vm_lxc_relpath ubuntu-latest x86_64; echo ---; vm_lxc_relpath debian x86_64; echo ---; vm_lxc_relpath arch x86_64; echo ---; vm_lxc_relpath nixos x86_64; echo ---; vm_lxc_relpath fedora x86_64; echo ---; vm_lxc_relpath gentoo x86_64; echo ---; vm_lxc_relpath ubuntu-latest aarch64",
    );
    expect(status).toBe(0);
    expect(out.split("\n")).toEqual([
      "ubuntu/resolute/amd64/cloud",
      "---",
      "debian/trixie/amd64/cloud",
      "---",
      "archlinux/current/amd64/cloud",
      "---",
      "nixos/26.05/amd64/default",
      "---",
      "fedora/44/amd64/cloud",
      "---",
      "gentoo/current/amd64/openrc",
      "---",
      "ubuntu/resolute/arm64/cloud",
    ]);
    expect(out).not.toContain("images:");
  });
});

describe("test-rig-vms args and cleanup", () => {
  test(" --only keeps the named guests", () => {
    const { out, status } = sourced(
      'vm_parse_args --only ubuntu-latest,debian && printf "%s\\n" "${VM_SELECTED[@]}"',
    );
    expect(status).toBe(0);
    expect(out.split("\n")).toEqual(["ubuntu-latest", "debian"]);
  });

  test("skips a second guest when image fingerprints match", () => {
    const match = sourced("vm_skip_duplicate ubuntu-latest debian abc abc; echo $?");
    const differ = sourced("vm_skip_duplicate ubuntu-latest debian abc def; echo $?");
    expect(match.status).toBe(0);
    expect(differ.status).toBe(0);
    expect(match.out).toBe("0");
    expect(differ.out).toBe("1");
  });

  test("reuses a disk already cached under the guest-arch filename", () => {
    const { out, status, err } = sourced(`
      d=$(mktemp -d)
      export XDG_CACHE_HOME="$d"
      mkdir -p "$d/rig/vm-images"
      echo leftover > "$d/rig/vm-images/ubuntu-latest-x86_64-20260909_07:42-disk.qcow2"
      p=$(vm_cached_disk ubuntu-latest x86_64 ubuntu/resolute/amd64/cloud 20260909_07:42)
      echo "PATH=$p"
      vm_download http://127.0.0.1:1/missing "$p"
      echo "BYTES=$(wc -c < "$p")"
      rm -rf "$d"
    `);
    expect(err).toBe("");
    expect(status).toBe(0);
    expect(out).toContain("using cached");
    expect(out).toContain("ubuntu-resolute-amd64-cloud-20260909_07:42-disk.qcow2");
    expect(out).toContain("BYTES=9");
    expect(out).not.toContain("downloading");
  });

  test("cleanup deletes qemu overlays, not cached images", () => {
    const { out, status } = sourced(
      "vm_cache_dir; echo ---; vm_cleanup_targets /tmp/rig-vm-debian-aarch64.overlay.qcow2",
    );
    expect(status).toBe(0);
    const [cache, , ...targets] = out.split("\n");
    expect(cache).toContain("vm-images");
    expect(targets.join(" ")).toContain("overlay");
    expect(targets.join(" ")).not.toContain("incus");
    expect(targets.some((t) => t.includes("vm-images") && !t.includes("overlay"))).toBe(false);
  });

  test("ctrl-c runs cleanup and removes guest data first", () => {
    const traps = sourced("vm_install_traps; trap -p INT; echo ---; trap -p TERM; echo ---; trap -p EXIT");
    expect(traps.status).toBe(0);
    expect(traps.out).toContain("vm_on_interrupt");
    expect(traps.out).toContain("vm_cleanup");

    const { out, status, err } = sourced(`
      d=$(mktemp -d)
      VM_QEMU_WORKDIR="$d"
      VM_KEEP=0
      VM_CLEANING=0
      mkdir -p "$d/guest"
      echo overlay > "$d/guest/disk.overlay.qcow2"
      echo 999999 > "$d/guest/qemu.pid"
      VM_QEMU_PIDS=(999999)
      VM_QEMU_OVERLAYS=("$d/guest/disk.overlay.qcow2")
      VM_QEMU_SEEDS=()
      vm_cleanup
      if [ -e "$d" ]; then echo STILL_THERE; else echo GONE; fi
    `);
    expect(status).toBe(0);
    expect(`${out}\n${err}`).toContain("removing guest data");
    expect(out).toContain("GONE");
    expect(out).not.toContain("STILL_THERE");
  });

  test("seed includes NoCloud DHCP so Incus images bring the NIC up", () => {
    const { out, status } = sourced(
      'd=$(mktemp -d) && vm_write_seed "$d" testhost "ssh-ed25519 AAAA test" && rg -l . "$d" && echo --- && rg -n "dhcp4" "$d/network-config" "$d/user-data"',
    );
    expect(status).toBe(0);
    expect(out).toContain("network-config");
    expect(out).toContain("user-data");
    expect(out).toContain("meta-data");
    expect(out).toContain("dhcp4");
  });

  test("seed stops Ubuntu sshd from ignoring home authorized_keys", () => {
    const { out, status } = sourced(
      'd=$(mktemp -d) && vm_write_seed "$d" testhost "ssh-ed25519 AAAA test" && rg -n "sshd -i|lock_passwd|hashed_passwd|package_update|bootcmd|apt-get install|10.0.2.3|mask --now|wait-online" "$d/user-data"',
    );
    expect(status).toBe(0);
    expect(out).toContain("sshd -i");
    expect(out).toContain("lock_passwd: false");
    expect(out).toContain('hashed_passwd: "*"');
    expect(out).toContain("package_update: false");
    expect(out).toContain("bootcmd:");
    expect(out).toContain("ttyAMA0");
    expect(out).toContain("10.0.2.3");
    expect(out).toContain("mask --now");
    expect(out).toContain("wait-online");
    expect(out).not.toContain("apt-get install");
    expect(out).not.toContain("CREDENTIALS_DIRECTORY");
  });

  test("disk inject writes an ssh host key so sshd can speak before cloud-init", async () => {
    const src = await Bun.file(SCRIPT).text();
    expect(src).toContain("ssh_host_ed25519_key");
    expect(src).toContain("PermitRootLogin prohibit-password");
    expect(src).toContain("/etc/machine-id");
  });

  test("aarch64 inject uses a static musl dropbear", () => {
    const { out, status } = sourced("vm_dropbear_static aarch64");
    expect(status).toBe(0);
    expect(out).toContain("dropbear");
    expect(out).toContain("aarch64");
  });

  test("x86_64 inject uses a static musl dropbear", () => {
    const { out, status } = sourced("vm_dropbear_static x86_64");
    expect(status).toBe(0);
    expect(out).toContain("dropbear");
    expect(out).toContain("x86_64");
  });

  test("dropbear is enabled by rc.local because debugfs cannot symlink", async () => {
    const src = await Bun.file(SCRIPT).text();
    expect(src).toContain("/etc/rc.local");
    expect(src).toContain("/etc/systemd/system-generators/rig-dropbear");
    expect(src).toContain("/root/dropbear");
    expect(src).toContain("/usr/lib/systemd/system-generators/systemd-ssh-generator");
    expect(src).not.toContain("symlink /etc/systemd/system/rig-dropbear.service");
  });

  test("guest bootstrap pins qemu user-net DNS", () => {
    const { out, status } = sourced("vm_guest_bootstrap_script");
    expect(status).toBe(0);
    expect(out).toContain("10.0.2.3");
    expect(out).toContain("/run/current-system/sw/bin");
  });

  test("injected guest net script uses env bash", async () => {
    const src = await Bun.file(SCRIPT).text();
    expect(src).toContain("#!/usr/bin/env bash\nfor n in /sys/class/net/en*");
    expect(src).not.toContain("#!/bin/sh");
  });

  test("guest smoke prefers the local install.sh copy", () => {
    const { out, status } = sourced("vm_guest_smoke_script https://example.test/install.sh agent@latest");
    expect(status).toBe(0);
    expect(out).toContain("/tmp/rig-install.sh");
  });

  test("guest smoke wraps the pushed binary and does not copy it back over the wrapper", () => {
    const { out, status } = sourced("vm_guest_smoke_script https://example.test/install.sh agent@latest");
    expect(status).toBe(0);
    expect(out).toContain("rig_wrap_fhs_if_needed");
    const wrapAt = out.lastIndexOf("rig_wrap_fhs_if_needed");
    const lastCopy = out.lastIndexOf("cp /tmp/rig-local");
    expect(lastCopy).toBeGreaterThan(-1);
    expect(wrapAt).toBeGreaterThan(lastCopy);
  });

  test("guest smoke does not emulate x86_64 on aarch64", () => {
    const { out, status } = sourced("vm_guest_smoke_script https://example.test/install.sh agent@latest");
    expect(status).toBe(0);
    expect(out).not.toContain("binfmt");
    expect(out).not.toContain("qemu-x86_64");
    expect(out).toContain("rig pull");
  });

  test("SSH client uses only the guest key", () => {
    const { out, status } = sourced("type vm_qemu_ssh | rg IdentitiesOnly");
    expect(status).toBe(0);
    expect(out).toContain("IdentitiesOnly=yes");
  });

  test("file push uses legacy SCP so nixpkgs dropbear does not need sftp-server", async () => {
    const src = await Bun.file(SCRIPT).text();
    expect(src).toContain("scp -O");
    expect(src).toContain("cat >");
  });

  test("SSH wait treats permission denied as a hard failure", () => {
    const { out, status, err } = sourced(`
      VM_SSH_WAIT_SLEEP=0
      vm_qemu_ssh() { echo 'rig@127.0.0.1: Permission denied (publickey,keyboard-interactive).' >&2; return 1; }
      vm_wait_ssh 22000 30 /tmp/does-not-exist
    `);
    expect(status).not.toBe(0);
    expect(`${out}\n${err}`).toContain("Permission denied");
    expect(`${out}\n${err}`).not.toContain("never came up");
  });

  test("SSH wait retries banner timeouts and prints progress", () => {
    const { out, status, err } = sourced(`
      VM_SSH_WAIT_SLEEP=0
      c=$(mktemp)
      echo 0 > "$c"
      vm_qemu_ssh() {
        n=$(cat "$c")
        n=$((n+1))
        echo "$n" > "$c"
        if [ "$n" -lt 3 ]; then
          echo 'Connection timed out during banner exchange' >&2
          return 1
        fi
        return 0
      }
      vm_wait_ssh 22000 10 /tmp/does-not-exist
      rm -f "$c"
    `);
    expect(status).toBe(0);
    expect(`${out}\n${err}`).toMatch(/SSH wait/i);
  });

  test(" --keep leaves instances alone", () => {
    const { out, status } = sourced('vm_parse_args --keep && echo "$VM_KEEP"');
    expect(status).toBe(0);
    expect(out).toBe("1");
  });
});
