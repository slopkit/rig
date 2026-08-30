import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, writeFileSync, rmSync, readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { loadKitConfig, pushLayer, pullLayer } from "../../src/lib/registry.ts";

const FIXTURE = join(tmpdir(), `kit-push-${process.pid}`);

describe("pushLayer", () => {
  beforeEach(() => {
    rmSync(FIXTURE, { recursive: true, force: true });
    mkdirSync(join(FIXTURE, "src", "mylayer"), { recursive: true });
    writeFileSync(join(FIXTURE, "src", "mylayer", "default.nix"), "{ ... }: { }\n");
    writeFileSync(join(FIXTURE, "src", "mylayer", "SKILL.md"), "# mylayer\n");
    mkdirSync(join(FIXTURE, "registry"), { recursive: true });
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
    rmSync(FIXTURE, { recursive: true, force: true });
  });

  test("copies a local layer dir into registry as name@tag", async () => {
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    const dest = await pushLayer(
      join(FIXTURE, "src", "mylayer"),
      "local/mylayer@v1",
      cfg,
    );
    expect(dest).toBe(join(FIXTURE, "registry", "mylayer"));
    expect(existsSync(join(dest, "default.nix"))).toBe(true);
    expect(readFileSync(join(dest, "SKILL.md"), "utf8")).toContain("mylayer");

    const cached = await pullLayer("local/mylayer@v1", cfg, join(FIXTURE, "cache"));
    expect(readFileSync(join(cached, "SKILL.md"), "utf8")).toContain("mylayer");
  });

  test("rejects http registries", async () => {
    writeFileSync(
      join(FIXTURE, "kit.toml"),
      `
[registries.remote]
[registries.remote.layers]
baseUrl = "https://layers.example/kit"
`,
    );
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    await expect(
      pushLayer(join(FIXTURE, "src", "mylayer"), "remote/mylayer@latest", cfg),
    ).rejects.toThrow(/http/i);
  });

  test("rejects push when source equals destination", async () => {
    writeFileSync(
      join(FIXTURE, "kit.toml"),
      `
[registries.local]
[registries.local.layers]
baseUrl = "${FIXTURE}/src"
`,
    );
    const cfg = loadKitConfig(join(FIXTURE, "kit.toml"));
    await expect(
      pushLayer(join(FIXTURE, "src", "mylayer"), "local/mylayer@latest", cfg),
    ).rejects.toThrow(/same path|overlap/i);
  });
});
