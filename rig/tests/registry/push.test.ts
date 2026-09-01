import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, writeFileSync, rmSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  loadKitConfig,
  pushLayer,
  pullLayer,
  FLAKE_REF_FILE,
  readFlakeRef,
} from "../../src/lib/registry.ts";

const FIXTURE = join(tmpdir(), `kit-push-test-${process.pid}`);
const savedKitConfigDir = process.env.KIT_CONFIG_DIR;
const savedKitUserConfig = process.env.KIT_USER_CONFIG;

describe("pushLayer", () => {
  beforeEach(() => {
    rmSync(FIXTURE, { recursive: true, force: true });
    process.env.KIT_CONFIG_DIR = join(FIXTURE, "xdg-empty");
    delete process.env.KIT_USER_CONFIG;
    mkdirSync(join(FIXTURE, "src", "mylayer"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "src", "mylayer", "flake.nix"),
      `{
  description = "kit layer: mylayer";
  outputs = { self, ... }: {
    kitLayers.mylayer = { ... }: {
      agent.layers.mylayer = { enable = true; description = "mylayer"; };
    };
    kitLayerMeta.mylayer = { name = "mylayer"; description = "mylayer"; depends = []; };
  };
}
`,
    );
    writeFileSync(join(FIXTURE, "src", "mylayer", "SKILL.md"), "# mylayer\n");
    writeFileSync(
      join(FIXTURE, "kit.toml"),
      `
[registries.local]
[registries.local.layers]
baseUrl = "${FIXTURE}/registry"
`,
    );
  });
  afterEach(() => {
    if (savedKitConfigDir === undefined) delete process.env.KIT_CONFIG_DIR;
    else process.env.KIT_CONFIG_DIR = savedKitConfigDir;
    if (savedKitUserConfig === undefined) delete process.env.KIT_USER_CONFIG;
    else process.env.KIT_USER_CONFIG = savedKitUserConfig;
    rmSync(FIXTURE, { recursive: true, force: true });
  });

  test("publishes flake + flake-ref.json into registry", async () => {
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    const dest = await pushLayer(
      join(FIXTURE, "src", "mylayer"),
      "local/mylayer@v1",
      cfg,
    );
    expect(dest).toBe(join(FIXTURE, "registry", "mylayer", "v1"));
    expect(existsSync(join(dest, "flake.nix"))).toBe(true);
    expect(existsSync(join(dest, FLAKE_REF_FILE))).toBe(true);
    const rec = (await readFlakeRef(dest))!;
    expect(rec.kind).toBe("flake");
    expect(rec.locked.narHash || rec.locked.path).toBeTruthy();

    const cached = await pullLayer("local/mylayer@v1", cfg, join(FIXTURE, "cache"));
    expect(existsSync(join(cached, FLAKE_REF_FILE))).toBe(true);
    expect((await readFlakeRef(cached))!.url).toContain("path:");
  });

  test("rejects http registries", async () => {
    writeFileSync(
      join(FIXTURE, "remote.toml"),
      `
[registries.remote]
[registries.remote.layers]
baseUrl = "https://layers.example/kit"
`,
    );
    const cfg = loadKitConfig(join(FIXTURE, "remote.toml"));
    await expect(
      pushLayer(join(FIXTURE, "src", "mylayer"), "remote/mylayer@latest", cfg),
    ).rejects.toThrow(/http/i);
  });

  test("rejects non-flake source", async () => {
    mkdirSync(join(FIXTURE, "src", "nofake"), { recursive: true });
    writeFileSync(join(FIXTURE, "src", "nofake", "default.nix"), "{ ... }: {}\n");
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    await expect(
      pushLayer(join(FIXTURE, "src", "nofake"), "local/nofake@latest", cfg),
    ).rejects.toThrow(/flake/i);
  });

  test("rejects push when source equals destination", async () => {
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    // First publish, then try to push the published path onto itself.
    const dest = await pushLayer(
      join(FIXTURE, "src", "mylayer"),
      "local/mylayer@latest",
      cfg,
    );
    await expect(pushLayer(dest, "local/mylayer@latest", cfg)).rejects.toThrow(
      /same path|overlap/i,
    );
  });
});
