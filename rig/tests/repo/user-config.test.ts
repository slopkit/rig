import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  loadKitConfig,
  loadUserRepositories,
  parseKitToml,
  userConfigPath,
} from "../../src/lib/registry.ts";
import { resolveImageName } from "../../src/lib/pull-image.ts";

const FIXTURE = join(tmpdir(), `kit-user-config-test-${process.pid}`);

const saved = {
  KIT_CONFIG_DIR: process.env.KIT_CONFIG_DIR,
  RIG_CONFIG_DIR: process.env.RIG_CONFIG_DIR,
  KIT_USER_CONFIG: process.env.KIT_USER_CONFIG,
  RIG_USER_CONFIG: process.env.RIG_USER_CONFIG,
  XDG_CONFIG_HOME: process.env.XDG_CONFIG_HOME,
};

function restoreEnv(): void {
  for (const [key, value] of Object.entries(saved)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
}

describe("user-global repositories", () => {
  beforeEach(() => {
    rmSync(FIXTURE, { recursive: true, force: true });
    mkdirSync(FIXTURE, { recursive: true });
    delete process.env.KIT_USER_CONFIG;
    delete process.env.RIG_USER_CONFIG;
    delete process.env.KIT_CONFIG_DIR;
    process.env.RIG_CONFIG_DIR = join(FIXTURE, "xdg");
  });

  afterEach(() => {
    restoreEnv();
    rmSync(FIXTURE, { recursive: true, force: true });
  });

  test("userConfigPath uses RIG_CONFIG_DIR/config.toml", () => {
    expect(userConfigPath()).toBe(join(FIXTURE, "xdg", "config.toml"));
  });

  test("RIG_USER_CONFIG overrides the path", () => {
    process.env.RIG_USER_CONFIG = join(FIXTURE, "custom.toml");
    expect(userConfigPath()).toBe(join(FIXTURE, "custom.toml"));
  });

  test("missing user config defaults to repo.slopkit.dev", () => {
    expect(loadUserRepositories()).toEqual(["https://repo.slopkit.dev"]);
  });

  test("loadKitConfig merges user repositories, ignores project rig.toml list", () => {
    mkdirSync(join(FIXTURE, "xdg"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "xdg", "config.toml"),
      `
repositories = [
  "https://cache.example.com",
  "s3://my-kit-cache",
]
`,
    );
    const project = join(FIXTURE, "kit.toml");
    writeFileSync(
      project,
      `
repositories = [
  "https://should-be-ignored.example",
]
[registries.local]
[registries.local.layers]
baseUrl = "./layers"
`,
    );
    const cfg = loadKitConfig(project);
    expect(cfg.registries.local?.layers?.baseUrl).toBe(join(FIXTURE, "layers"));
    expect(cfg.repositories).toEqual([
      "https://cache.example.com",
      "s3://my-kit-cache",
    ]);
    expect(
      parseKitToml(`
repositories = [ "https://should-be-ignored.example" ]
[registries.local]
`).repositories,
    ).toEqual([]);
  });

  test("bare pull walks user-global repositories", () => {
    const cfg = {
      registries: {},
      repositories: ["s3://one", "https://two.example"],
    };
    const refs = resolveImageName("deepwriter@0.1.0", cfg);
    expect(refs.map((r) => r.repo)).toEqual([
      "s3://one",
      "s3://one",
      "https://two.example",
      "https://two.example",
    ]);
  });
});
