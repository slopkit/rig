import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, writeFileSync, rmSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  loadKitConfig,
  parseLayerRef,
  pullLayer,
  defaultCacheDir,
  FLAKE_REF_FILE,
  readFlakeRef,
} from "../../src/lib/registry.ts";

const FIXTURE = join(tmpdir(), `kit-registry-test-${process.pid}`);
const savedKitConfigDir = process.env.KIT_CONFIG_DIR;
const savedRigConfigDir = process.env.RIG_CONFIG_DIR;
const savedKitUserConfig = process.env.KIT_USER_CONFIG;
const savedRigUserConfig = process.env.RIG_USER_CONFIG;

function isolateUserConfig(): void {
  process.env.RIG_CONFIG_DIR = join(FIXTURE, "xdg-empty");
  delete process.env.KIT_CONFIG_DIR;
  delete process.env.KIT_USER_CONFIG;
  delete process.env.RIG_USER_CONFIG;
}

function restoreUserConfig(): void {
  if (savedKitConfigDir === undefined) delete process.env.KIT_CONFIG_DIR;
  else process.env.KIT_CONFIG_DIR = savedKitConfigDir;
  if (savedRigConfigDir === undefined) delete process.env.RIG_CONFIG_DIR;
  else process.env.RIG_CONFIG_DIR = savedRigConfigDir;
  if (savedKitUserConfig === undefined) delete process.env.KIT_USER_CONFIG;
  else process.env.KIT_USER_CONFIG = savedKitUserConfig;
  if (savedRigUserConfig === undefined) delete process.env.RIG_USER_CONFIG;
  else process.env.RIG_USER_CONFIG = savedRigUserConfig;
}

function writeToml(path: string, body: string): void {
  mkdirSync(join(path, ".."), { recursive: true });
  writeFileSync(path, body);
}

describe("parseLayerRef", () => {
  test("parses registry/name@tag", () => {
    expect(parseLayerRef("kit/gitlab@latest")).toEqual({
      registry: "kit",
      name: "gitlab",
      tag: "latest",
    });
  });

  test("defaults tag to latest", () => {
    expect(parseLayerRef("kit/gitlab")).toEqual({
      registry: "kit",
      name: "gitlab",
      tag: "latest",
    });
  });

  test("parses bare name as local registry", () => {
    expect(parseLayerRef("gitlab@v1")).toEqual({
      registry: "local",
      name: "gitlab",
      tag: "v1",
    });
  });
});

describe("loadKitConfig", () => {
  beforeEach(() => {
    rmSync(FIXTURE, { recursive: true, force: true });
    mkdirSync(FIXTURE, { recursive: true });
    isolateUserConfig();
  });
  afterEach(() => {
    restoreUserConfig();
    rmSync(FIXTURE, { recursive: true, force: true });
  });

  test("parses registries with layers baseUrl", () => {
    const path = join(FIXTURE, "kit.toml");
    writeToml(
      path,
      `
[registries.local]
[registries.local.layers]
baseUrl = "${FIXTURE}/layers"

[registries.kit]
[registries.kit.nix]
cache = "https://cache.example/kit"
[registries.kit.oci]
repo = "ghcr.io/example/kit"
[registries.kit.layers]
baseUrl = "https://layers.example/kit"
`,
    );
    const cfg = loadKitConfig(path);
    expect(cfg.registries.local?.layers?.baseUrl).toBe(`${FIXTURE}/layers`);
    expect(cfg.registries.kit?.nix?.cache).toBe("https://cache.example/kit");
    expect(cfg.registries.kit?.oci?.repo).toBe("ghcr.io/example/kit");
    expect(cfg.registries.kit?.layers?.baseUrl).toBe("https://layers.example/kit");
  });

  test("missing file is an empty config", () => {
    const cfg = loadKitConfig(join(FIXTURE, "missing.toml"));
    expect(cfg.registries).toEqual({});
    expect(cfg.repositories).toEqual([]);
  });

  test("missing file still loads user-global repositories", () => {
    mkdirSync(join(FIXTURE, "xdg-empty"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "xdg-empty", "config.toml"),
      `repositories = ["https://repo.slopkit.dev"]\n`,
    );
    const cfg = loadKitConfig(join(FIXTURE, "missing.toml"));
    expect(cfg.registries).toEqual({});
    expect(cfg.repositories).toEqual(["https://repo.slopkit.dev"]);
  });

  test("empty file is an empty config", () => {
    const path = join(FIXTURE, "rig.toml");
    writeToml(path, "");
    const cfg = loadKitConfig(path);
    expect(cfg.registries).toEqual({});
    expect(cfg.repositories).toEqual([]);
  });
});

describe("pullLayer", () => {
  beforeEach(() => {
    rmSync(FIXTURE, { recursive: true, force: true });
    isolateUserConfig();
    mkdirSync(join(FIXTURE, "layers", "demo"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "layers", "demo", "flake.nix"),
      `{
  description = "kit layer: demo";
  outputs = { self, ... }: {
    kitLayers.demo = { ... }: { agent.layers.demo = { enable = true; description = "demo"; }; };
    kitLayerMeta.demo = { name = "demo"; description = "demo"; depends = []; };
  };
}
`,
    );
    writeFileSync(
      join(FIXTURE, "kit.toml"),
      `
[registries.local]
[registries.local.layers]
baseUrl = "${FIXTURE}/layers"
`,
    );
  });
  afterEach(() => {
    restoreUserConfig();
    rmSync(FIXTURE, { recursive: true, force: true });
  });

  test("caches flake-ref.json (no source tree copy)", async () => {
    const cacheDir = join(FIXTURE, "cache");
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    const dest = await pullLayer("local/demo@latest", cfg, cacheDir);
    expect(dest).toBe(join(cacheDir, "local", "demo", "latest"));
    expect(existsSync(join(dest, FLAKE_REF_FILE))).toBe(true);
    expect(existsSync(join(dest, "flake.nix"))).toBe(false);
    const rec = (await readFlakeRef(dest))!;
    expect(rec.kind).toBe("flake");
    expect(rec.url).toContain("path:");
    expect(rec.locked.narHash || rec.locked.path).toBeTruthy();
  });

  test("wipes stale cache files on re-pull", async () => {
    const cacheDir = join(FIXTURE, "cache");
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    const dest = await pullLayer("local/demo@latest", cfg, cacheDir);
    writeFileSync(join(dest, "STALE.md"), "gone\n");
    await pullLayer("local/demo@latest", cfg, cacheDir);
    expect(existsSync(join(dest, "STALE.md"))).toBe(false);
    expect(existsSync(join(dest, FLAKE_REF_FILE))).toBe(true);
  });

  test("rejects unknown registry", async () => {
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    await expect(pullLayer("missing/demo@latest", cfg, join(FIXTURE, "cache"))).rejects.toThrow(
      /unknown registry/i,
    );
  });
});

describe("defaultCacheDir", () => {
  test("uses XDG or home under .cache/rig/layers", () => {
    const d = defaultCacheDir();
    expect(d.includes("rig")).toBe(true);
    expect(d.includes("layers")).toBe(true);
  });
});
