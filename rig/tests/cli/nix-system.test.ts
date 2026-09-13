import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  applyHostClosure,
  cardSystem,
  closureForSystem,
  flakeInstallable,
  hostNixSystem,
  mergeCardSystems,
  parseNixSystem,
  stampPublishedCard,
} from "../../src/lib/nix-system.ts";

describe("nix-system", () => {
  test("parses known triples", () => {
    expect(parseNixSystem("aarch64-linux")).toBe("aarch64-linux");
    expect(parseNixSystem("aarch64-darwin")).toBe("aarch64-darwin");
    expect(() => parseNixSystem("armv7l-linux")).toThrow(/unknown Nix system/);
  });

  test("maps Node platform/arch to a Nix system", () => {
    expect(hostNixSystem("linux", "x64")).toBe("x86_64-linux");
    expect(hostNixSystem("linux", "arm64")).toBe("aarch64-linux");
    expect(hostNixSystem("darwin", "arm64")).toBe("aarch64-darwin");
    expect(hostNixSystem("darwin", "x64")).toBe("x86_64-darwin");
  });

  test("a card without system has no implied architecture", () => {
    expect(cardSystem({})).toBeUndefined();
    expect(cardSystem({ system: "aarch64-linux" })).toBe("aarch64-linux");
    expect(() => closureForSystem({ storePath: "/nix/store/x86-root" }, "x86_64-linux")).toThrow(
      /no x86_64-linux closure/,
    );
  });

  test("pull picks the host closure and refuses a foreign one", () => {
    const card = {
      system: "x86_64-linux" as const,
      storePath: "/nix/store/x86-root",
      systems: {
        "x86_64-linux": { storePath: "/nix/store/x86-root" },
        "aarch64-linux": { storePath: "/nix/store/arm-root" },
      },
    };
    expect(closureForSystem(card, "aarch64-linux").storePath).toBe("/nix/store/arm-root");
    expect(
      closureForSystem(
        { system: "x86_64-linux", storePath: "/nix/store/x86-root" },
        "x86_64-linux",
      ).storePath,
    ).toBe("/nix/store/x86-root");
    expect(() =>
      closureForSystem(
        { system: "x86_64-linux", storePath: "/nix/store/x86-root" },
        "aarch64-linux",
      ),
    ).toThrow(/no aarch64-linux closure/);
  });

  test("merge keeps the other architecture's storePath", () => {
    const next = mergeCardSystems(
      { "x86_64-linux": { storePath: "/nix/store/x86" } },
      "aarch64-linux",
      { storePath: "/nix/store/arm" },
    );
    expect(next["x86_64-linux"]?.storePath).toBe("/nix/store/x86");
    expect(next["aarch64-linux"]?.storePath).toBe("/nix/store/arm");
  });

  test("native installable is the attr; cross uses pkgsCross output", () => {
    expect(flakeInstallable("/repo", "agents-deepwriter-root", "x86_64-linux", "x86_64-linux")).toBe(
      "/repo#agents-deepwriter-root",
    );
    expect(
      flakeInstallable("/repo", "agents-deepwriter-root", "aarch64-linux", "x86_64-linux"),
    ).toBe("/repo#cross.aarch64-linux.agents-deepwriter-root");
    expect(
      flakeInstallable("/repo", "agents-deepwriter-root", "aarch64-darwin", "x86_64-linux"),
    ).toBe("/repo#cross.aarch64-darwin.agents-deepwriter-root");
  });

  test("publish of a second arch keeps the previous top-level storePath", () => {
    const x86 = {
      system: "x86_64-linux" as const,
      storePath: "/nix/store/x86-root",
      materializeStorePath: "/nix/store/x86-home",
      sizeBytes: 10,
      homeSizeBytes: 1,
      layers: [{ name: "base", storePath: "/nix/store/x86-base", sizeBytes: 1 }],
    };
    const stamped = stampPublishedCard(
      {
        storePath: "/nix/store/arm-root",
        materializeStorePath: "/nix/store/arm-home",
        sizeBytes: 11,
        homeSizeBytes: 2,
        layers: [{ name: "base", storePath: "/nix/store/arm-base", sizeBytes: 2 }],
      },
      "aarch64-linux",
      {
        storePath: "/nix/store/arm-root",
        materializeStorePath: "/nix/store/arm-home",
        sizeBytes: 11,
        homeSizeBytes: 2,
        layers: { base: { storePath: "/nix/store/arm-base", sizeBytes: 2 } },
      },
      x86,
    );
    expect(stamped.storePath).toBe("/nix/store/x86-root");
    expect(stamped.system).toBe("x86_64-linux");
    expect(stamped.layers?.[0]?.storePath).toBe("/nix/store/x86-base");
    expect(stamped.systems?.["aarch64-linux"]?.storePath).toBe("/nix/store/arm-root");
    expect(stamped.systems?.["x86_64-linux"]?.storePath).toBe("/nix/store/x86-root");
    expect(stamped.homeSizeBytes).toBe(1);
    expect(stamped.systems?.["x86_64-linux"]?.homeSizeBytes).toBe(1);
    expect(stamped.systems?.["aarch64-linux"]?.homeSizeBytes).toBe(2);
  });

  test("pull rewrites top-level paths to the host closure", () => {
    const card = {
      kind: "agent",
      storePath: "/nix/store/x86-root",
      layers: [{ name: "base", storePath: "/nix/store/x86-base" }],
      systems: {
        "x86_64-linux": {
          storePath: "/nix/store/x86-root",
          layers: { base: { storePath: "/nix/store/x86-base" } },
        },
        "aarch64-linux": {
          storePath: "/nix/store/arm-root",
          layers: { base: { storePath: "/nix/store/arm-base" } },
        },
      },
    };
    const pulled = applyHostClosure(card, "aarch64-linux");
    expect(pulled.storePath).toBe("/nix/store/arm-root");
    expect(pulled.layers?.[0]?.storePath).toBe("/nix/store/arm-base");
  });

  test("pull copies home size and sizeMiB from the host closure", () => {
    const card = {
      kind: "agent",
      sizeBytes: 10 * 1024 * 1024,
      sizeMiB: 10,
      homeSizeBytes: 1024 * 1024,
      storePath: "/nix/store/x86-root",
      materializeStorePath: "/nix/store/x86-home",
      layers: [{ name: "base", storePath: "/nix/store/x86-base", sizeBytes: 8 * 1024 * 1024 }],
      systems: {
        "x86_64-linux": {
          storePath: "/nix/store/x86-root",
          materializeStorePath: "/nix/store/x86-home",
          sizeBytes: 10 * 1024 * 1024,
          homeSizeBytes: 1024 * 1024,
          layers: { base: { storePath: "/nix/store/x86-base", sizeBytes: 8 * 1024 * 1024 } },
        },
        "aarch64-linux": {
          storePath: "/nix/store/arm-root",
          materializeStorePath: "/nix/store/arm-home",
          sizeBytes: 22 * 1024 * 1024,
          homeSizeBytes: 4 * 1024 * 1024,
          layers: { base: { storePath: "/nix/store/arm-base", sizeBytes: 15 * 1024 * 1024 } },
        },
      },
    };
    const pulled = applyHostClosure(card, "aarch64-linux");
    expect(pulled.sizeBytes).toBe(22 * 1024 * 1024);
    expect(pulled.sizeMiB).toBe(22);
    expect(pulled.homeSizeBytes).toBe(4 * 1024 * 1024);
    expect(pulled.materializeStorePath).toBe("/nix/store/arm-home");
    expect(pulled.layers?.[0]?.sizeBytes).toBe(15 * 1024 * 1024);
  });

  test("first publish of an arch does not invent a foreign systems entry", () => {
    const stamped = stampPublishedCard(
      { storePath: "/nix/store/arm-root", sizeBytes: 3 },
      "aarch64-linux",
      { storePath: "/nix/store/arm-root", sizeBytes: 3 },
    );
    expect(stamped.system).toBe("aarch64-linux");
    expect(stamped.storePath).toBe("/nix/store/arm-root");
    expect(stamped.systems?.["aarch64-linux"]?.storePath).toBe("/nix/store/arm-root");
    expect(stamped.systems?.["x86_64-linux"]).toBeUndefined();
  });

  test("umbrella flake cross-builds with pkgsCross, not qemu-user", () => {
    const src = readFileSync(join(import.meta.dir, "../../../flake.nix"), "utf8");
    expect(src).toContain("pkgsCross");
    expect(src).toContain("aarch64-multiplatform");
    expect(src).toContain("aarch64-darwin");
    expect(src).toContain("x86_64-darwin");
    expect(src).toContain("cross-compile");
    expect(src).not.toContain("binfmt");
  });
});
