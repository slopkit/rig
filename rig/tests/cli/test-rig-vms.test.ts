import { describe, expect, test } from "bun:test";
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
      "ubuntu-lts",
      "debian",
      "arch",
      "nixos",
      "fedora",
      "gentoo",
    ]);
  });

  test("names instances with a rig-vm- prefix that includes arch", () => {
    const { out, status } = sourced("vm_instance_name ubuntu-lts x86_64");
    expect(status).toBe(0);
    expect(out).toBe("rig-vm-ubuntu-lts-x86_64");
  });

  test("runs aarch64 for ubuntu debian fedora nixos, not arch or gentoo", () => {
    const yes = sourced(
      "vm_arches_for ubuntu-lts; echo ---; vm_arches_for debian; echo ---; vm_arches_for fedora; echo ---; vm_arches_for nixos",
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

  test("points at linuxcontainers VM disks, not an Incus daemon", () => {
    const { out, status } = sourced(
      "vm_lxc_relpath ubuntu-latest x86_64; echo ---; vm_lxc_relpath debian x86_64; echo ---; vm_lxc_relpath arch x86_64; echo ---; vm_lxc_relpath nixos x86_64; echo ---; vm_lxc_relpath fedora x86_64; echo ---; vm_lxc_relpath gentoo x86_64; echo ---; vm_lxc_relpath ubuntu-lts x86_64; echo ---; vm_lxc_relpath ubuntu-latest aarch64",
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
      "ubuntu/resolute/amd64/cloud",
      "---",
      "ubuntu/resolute/arm64/cloud",
    ]);
    expect(out).not.toContain("images:");
  });
});

describe("test-rig-vms args and cleanup", () => {
  test(" --only keeps the named guests", () => {
    const { out, status } = sourced(
      'vm_parse_args --only ubuntu-lts,debian && printf "%s\\n" "${VM_SELECTED[@]}"',
    );
    expect(status).toBe(0);
    expect(out.split("\n")).toEqual(["ubuntu-lts", "debian"]);
  });

  test("skips a second guest when image fingerprints match", () => {
    const match = sourced("vm_skip_duplicate ubuntu-latest ubuntu-lts abc abc; echo $?");
    const differ = sourced("vm_skip_duplicate ubuntu-latest debian abc def; echo $?");
    expect(match.status).toBe(0);
    expect(differ.status).toBe(0);
    expect(match.out).toBe("0");
    expect(differ.out).toBe("1");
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

  test(" --keep leaves instances alone", () => {
    const { out, status } = sourced('vm_parse_args --keep && echo "$VM_KEEP"');
    expect(status).toBe(0);
    expect(out).toBe("1");
  });
});
