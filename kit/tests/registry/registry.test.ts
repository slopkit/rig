import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, writeFileSync, rmSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  loadKitConfig,
  parseLayerRef,
  pullLayer,
  defaultCacheDir,
} from "../../src/lib/registry.ts";

const FIXTURE = join(tmpdir(), `kit-registry-test-${process.pid}`);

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
  });
  afterEach(() => {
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
});

describe("pullLayer", () => {
  beforeEach(() => {
    rmSync(FIXTURE, { recursive: true, force: true });
    mkdirSync(join(FIXTURE, "layers", "gitlab"), { recursive: true });
    writeFileSync(join(FIXTURE, "layers", "gitlab", "default.nix"), "{ ... }: {}\n");
    writeFileSync(join(FIXTURE, "layers", "gitlab", "SKILL.md"), "# gitlab\n");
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
    rmSync(FIXTURE, { recursive: true, force: true });
  });

  test("copies local path refs into cache", async () => {
    const cacheDir = join(FIXTURE, "cache");
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    const dest = await pullLayer("local/gitlab@latest", cfg, cacheDir);
    expect(dest).toBe(join(cacheDir, "local", "gitlab", "latest"));
    expect(existsSync(join(dest, "default.nix"))).toBe(true);
    expect(readFileSync(join(dest, "SKILL.md"), "utf8")).toContain("gitlab");
  });

  test("wipes stale cache files on re-pull", async () => {
    const cacheDir = join(FIXTURE, "cache");
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    const dest = await pullLayer("local/gitlab@latest", cfg, cacheDir);
    writeFileSync(join(dest, "STALE.md"), "should not survive re-pull\n");
    expect(existsSync(join(dest, "STALE.md"))).toBe(true);
    // Remove SKILL.md from source so we also prove deletes propagate.
    rmSync(join(FIXTURE, "layers", "gitlab", "SKILL.md"));
    await pullLayer("local/gitlab@latest", cfg, cacheDir);
    expect(existsSync(join(dest, "STALE.md"))).toBe(false);
    expect(existsSync(join(dest, "SKILL.md"))).toBe(false);
    expect(existsSync(join(dest, "default.nix"))).toBe(true);
  });

  test("rejects unknown registry", async () => {
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    await expect(pullLayer("missing/gitlab@latest", cfg, join(FIXTURE, "cache"))).rejects.toThrow(
      /unknown registry/i,
    );
  });
});

describe("defaultCacheDir", () => {
  test("uses XDG or home under .cache/kit/layers", () => {
    const d = defaultCacheDir();
    expect(d.includes("kit")).toBe(true);
    expect(d.includes("layers")).toBe(true);
  });
});
