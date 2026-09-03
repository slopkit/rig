import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import {
  officialNixTarballUrl,
  PINNED_NIX_VERSION,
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

  test("pinned tarball URL is official", () => {
    expect(officialNixTarballUrl(PINNED_NIX_VERSION)).toContain(
      `nix-${PINNED_NIX_VERSION}-x86_64-linux.tar.xz`,
    );
  });
});
