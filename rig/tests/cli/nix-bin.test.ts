import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import {
  ensureNixExperimental,
  isNixPortableBinary,
  NIX_PORTABLE_VERSION,
  portableNixUrl,
  resolveNix,
} from "../../src/lib/nix-bin.ts";

describe("resolveNix", () => {
  test("uses $NIX first", async () => {
    const nix = await resolveNix({
      env: { NIX: "/opt/custom/nix" },
      which: () => "/usr/bin/nix",
    });
    expect(nix).toBe("/opt/custom/nix");
  });

  test("uses PATH when NIX is unset", async () => {
    const nix = await resolveNix({
      env: {},
      which: (name) => (name === "nix" ? "/usr/bin/nix" : null),
    });
    expect(nix).toBe("/usr/bin/nix");
  });

  test("installs into RIG_NIX_HOME when PATH has no nix", async () => {
    const dest = "/tmp/rig-nix-home-test";
    let installed = "";
    let present = false;
    const nix = await resolveNix({
      env: { RIG_NIX_HOME: dest },
      which: () => null,
      exists: () => present,
      install: async (prefix) => {
        installed = prefix;
        present = true;
      },
    });
    expect(installed).toBe(dest);
    expect(nix).toBe(join(dest, "bin", "nix"));
  });

  test("uses ~/.local/bin/nix when PATH has no nix", async () => {
    const bin = "/home/agent/.local/bin/nix";
    const nix = await resolveNix({
      env: { HOME: "/home/agent" },
      which: () => null,
      exists: (p) => p === bin,
      install: async () => {
        throw new Error("should not install");
      },
    });
    expect(nix).toBe(bin);
  });

  test("reuses an existing Rig-owned prefix without installing", async () => {
    const dest = "/tmp/rig-nix-home-reuse";
    let installed = "";
    const nix = await resolveNix({
      env: { RIG_NIX_HOME: dest },
      which: () => null,
      exists: (p) => p === join(dest, "bin", "nix"),
      install: async (prefix) => {
        installed = prefix;
      },
    });
    expect(installed).toBe("");
    expect(nix).toBe(join(dest, "bin", "nix"));
  });

  test("enables nix-command and flakes on NIX_CONFIG", () => {
    const env: NodeJS.ProcessEnv = {};
    ensureNixExperimental(env);
    expect(env.NIX_CONFIG).toContain("nix-command");
    expect(env.NIX_CONFIG).toContain("flakes");
  });

  test("keeps existing NIX_CONFIG keys when enabling features", () => {
    const env: NodeJS.ProcessEnv = { NIX_CONFIG: "max-jobs = 2" };
    ensureNixExperimental(env);
    expect(env.NIX_CONFIG).toContain("max-jobs = 2");
    expect(env.NIX_CONFIG).toContain("nix-command");
  });

  test("pins DavHau nix-portable for Linux", () => {
    expect(portableNixUrl("linux", "x64")).toBe(
      `https://github.com/DavHau/nix-portable/releases/download/${NIX_PORTABLE_VERSION}/nix-portable-x86_64`,
    );
    expect(portableNixUrl("linux", "arm64")).toContain("nix-portable-aarch64");
    expect(portableNixUrl("darwin", "arm64")).toBeNull();
  });
});

describe("isNixPortableBinary", () => {
  test("treats a shebang head as nix-portable", () => {
    expect(isNixPortableBinary("/home/x/.local/bin/nix", Buffer.from("#!"))).toBe(true);
  });

  test("treats an ELF head as a real Nix", () => {
    expect(isNixPortableBinary("/nix/store/aaa-nix/bin/nix", Buffer.from("\x7fELF"))).toBe(
      false,
    );
  });

  test("treats a nix-portable path as portable without reading the file", () => {
    expect(isNixPortableBinary("/home/x/.local/share/rig/nix-portable")).toBe(true);
  });

  test("reads the binary when no head is passed", () => {
    const nix = Bun.which("nix");
    expect(nix).toBeTruthy();
    expect(isNixPortableBinary(nix!)).toBe(false);
  });
});
