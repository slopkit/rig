import { afterEach, describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { collectNukePaths, nukeLocal } from "../../src/lib/nuke.ts";

const DIR = join(tmpdir(), `rig-nuke-${process.pid}`);

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

describe("collectNukePaths", () => {
  test("lists data, config, cache, portable nix, and the rig binary", () => {
    const home = join(DIR, "home");
    const paths = collectNukePaths({
      HOME: home,
    });
    expect(paths).toContain(join(home, ".local", "share", "rig"));
    expect(paths).toContain(join(home, ".config", "rig"));
    expect(paths).toContain(join(home, ".cache", "rig"));
    expect(paths).toContain(join(home, ".local", "bin", "rig"));
    expect(paths).toContain(join(home, ".local", "bin", "nix"));
    expect(paths).toContain(join(home, ".nix-portable"));
    expect(paths.some((p) => p === "/nix" || p.startsWith("/nix/"))).toBe(false);
  });

  test("honors XDG and RIG_* overrides", () => {
    const paths = collectNukePaths({
      HOME: join(DIR, "home"),
      XDG_DATA_HOME: join(DIR, "data"),
      XDG_CONFIG_HOME: join(DIR, "cfg"),
      XDG_CACHE_HOME: join(DIR, "cache"),
      RIG_BIN: join(DIR, "bin", "rig"),
      RIG_NIX_BIN: join(DIR, "bin", "nix"),
      NP_LOCATION: join(DIR, "np"),
    });
    expect(paths).toContain(join(DIR, "data", "rig"));
    expect(paths).toContain(join(DIR, "cfg", "rig"));
    expect(paths).toContain(join(DIR, "cache", "rig"));
    expect(paths).toContain(join(DIR, "bin", "rig"));
    expect(paths).toContain(join(DIR, "bin", "nix"));
    expect(paths).toContain(join(DIR, "np"));
  });
});

describe("nukeLocal", () => {
  test("refuses without --confirm", () => {
    expect(() => nukeLocal({ confirm: false, paths: [join(DIR, "x")] })).toThrow(
      /--confirm/,
    );
  });

  test("removes existing paths and skips missing ones", () => {
    const data = join(DIR, "data", "rig");
    mkdirSync(join(data, "store", "nix", "store"), { recursive: true });
    writeFileSync(join(data, "rigdb.sqlite"), "db");
    const nix = join(DIR, "bin", "nix");
    mkdirSync(join(DIR, "bin"), { recursive: true });
    writeFileSync(nix, "portable");
    const missing = join(DIR, "nope");

    const removed = nukeLocal({
      confirm: true,
      paths: [data, nix, missing],
    });
    expect(removed).toEqual([data, nix]);
    expect(existsSync(data)).toBe(false);
    expect(existsSync(nix)).toBe(false);
  });
});
