import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { commandHelp } from "../../src/lib/help.ts";
import {
  formatPulledInspect,
  inspectTarget,
  isExplicitInspectPath,
  resolveInspectTarget,
  type InspectCatalog,
} from "../../src/lib/inspect.ts";
import type { ArtifactCard } from "../../src/lib/card.ts";
import { openRigDb, recordPulledImage } from "../../src/lib/local-images.ts";

const DIR = join("/tmp", `rig-inspect-${process.pid}`);

const catalog: InspectCatalog = {
  layers: {
    lol: {
      name: "lol",
      description: "Local layer",
      dir: join(DIR, "layers", "lol"),
      depends: [],
      skills: [],
      models: { default: null, providers: {} },
      mcp: {},
      secrets: {},
      sandbox: {
        networkAllow: [],
        networkDeny: [],
        fsWriteAllow: [],
        fsWriteDeny: [],
      },
      files: [],
      hooks: [],
      image: null,
      enable: true,
      packages: [],
      scripts: {},
      privileged: [],
      triggerProvider: null,
      triggers: {},
    },
  },
  agents: {
    lol: {
      name: "lol",
      description: "Local agent",
      composeDeclared: ["lol"],
      compose: ["lol"],
    },
  },
};

function card(overrides: Partial<ArtifactCard> = {}): ArtifactCard {
  return {
    kind: "agent",
    name: "pulled",
    tag: "latest",
    description: "Pulled card",
    repo: "https://repo.test",
    image: "https://repo.test/agents/pulled@latest",
    avatarUrl: "",
    compose: ["base", "pulled"],
    depends: ["base"],
    layers: [],
    secrets: [{ name: "TOKEN", required: true }],
    skills: ["skill"],
    mcp: ["server"],
    sandbox: { networkAllow: 1, writeAllow: 2 },
    sizeBytes: 1,
    sizeMiB: 0,
    pulls: 1,
    versions: [],
    publishedAt: "",
    pullCommand: "rig pull",
    storePath: "/nix/store/pulled-root",
    ...overrides,
  };
}

afterEach(() => rmSync(DIR, { recursive: true, force: true }));

describe("inspect lookup", () => {
  test("recognizes explicit relative and absolute paths, not image refs", () => {
    expect(isExplicitInspectPath("./layers/lol")).toBe(true);
    expect(isExplicitInspectPath("./lol")).toBe(true);
    expect(isExplicitInspectPath("layers/lol")).toBe(true);
    expect(isExplicitInspectPath("agents/notes")).toBe(true);
    expect(isExplicitInspectPath("/tmp/lol")).toBe(true);
    expect(isExplicitInspectPath("lol@latest")).toBe(false);
    expect(isExplicitInspectPath("https://repo.test/agents/lol@latest")).toBe(false);
  });

  test("uses explicit paths before local catalog names", () => {
    mkdirSync(join(DIR, "layers", "lol"), { recursive: true });
    writeFileSync(join(DIR, "layers", "lol", "default.nix"), "{ ... }: { description = \"lol\"; }\n");
    const result = resolveInspectTarget("./layers/lol", {
      cwd: DIR,
      catalog: { layers: {}, agents: {} },
      pulled: [],
    });
    expect(result).toMatchObject({ source: "local", kind: "layer", name: "lol" });
  });

  test("resolves unprefixed workspace paths, direct default.nix, and absolute directories", () => {
    mkdirSync(join(DIR, "layers", "lol"), { recursive: true });
    mkdirSync(join(DIR, "agents", "notes"), { recursive: true });
    writeFileSync(join(DIR, "layers", "lol", "default.nix"), "{ ... }: { description = \"lol\"; }\n");
    writeFileSync(join(DIR, "agents", "notes", "default.nix"), "{ layers, ... }: { name = \"notes\"; compose = [ ]; }\n");
    const empty = { layers: {}, agents: {} };
    expect(resolveInspectTarget("layers/lol", { cwd: DIR, catalog: empty, pulled: [] }))
      .toMatchObject({ kind: "layer", name: "lol", path: join(DIR, "layers", "lol", "default.nix") });
    expect(resolveInspectTarget("agents/notes", { cwd: DIR, catalog: empty, pulled: [] }))
      .toMatchObject({ kind: "agent", name: "notes", path: join(DIR, "agents", "notes", "default.nix") });
    expect(resolveInspectTarget(join(DIR, "layers", "lol"), { cwd: DIR, catalog: empty, pulled: [] }))
      .toMatchObject({ kind: "layer", name: "lol", path: join(DIR, "layers", "lol", "default.nix") });
    expect(resolveInspectTarget(join(DIR, "layers", "lol", "default.nix"), { cwd: DIR, catalog: empty, pulled: [] }))
      .toMatchObject({ kind: "layer", name: "lol", path: join(DIR, "layers", "lol", "default.nix") });
  });

  test("resolves ./lol from the caller's layers directory without a catalog entry", () => {
    mkdirSync(join(DIR, "layers", "lol"), { recursive: true });
    writeFileSync(join(DIR, "layers", "lol", "default.nix"), "{ ... }: { description = \"lol\"; }\n");
    expect(resolveInspectTarget("./lol", {
      cwd: join(DIR, "layers"),
      catalog: { layers: {}, agents: {} },
      pulled: [],
    })).toMatchObject({
      kind: "layer",
      name: "lol",
      path: join(DIR, "layers", "lol", "default.nix"),
    });
  });

  test("resolves local names before pulled references", () => {
    const result = resolveInspectTarget("lol", {
      cwd: DIR,
      catalog,
      pulled: [{ kind: "agent", name: "lol", tag: "latest", image: "lol@latest" }],
    });
    expect(result).toMatchObject({ source: "local", kind: "layer", name: "lol" });
  });

  test("resolves pulled names, tagged refs, and URLs without a workspace", () => {
    const pulled = [
      { kind: "agent" as const, name: "pulled", tag: "latest", image: card().image },
      { kind: "layer" as const, name: "lol", tag: "dev", image: "https://repo.test/layers/lol@dev" },
    ];
    expect(resolveInspectTarget("pulled", { cwd: DIR, catalog: { layers: {}, agents: {} }, pulled }))
      .toMatchObject({ source: "pulled", kind: "agent", name: "pulled", tag: "latest" });
    expect(resolveInspectTarget("lol@dev", { cwd: DIR, catalog: { layers: {}, agents: {} }, pulled }))
      .toMatchObject({ source: "pulled", kind: "layer", name: "lol", tag: "dev" });
    expect(
      resolveInspectTarget(card().image, { cwd: DIR, catalog: { layers: {}, agents: {} }, pulled }),
    ).toMatchObject({ source: "pulled", kind: "agent", name: "pulled", tag: "latest" });
  });

  test("reports missing explicit paths instead of falling back to names", () => {
    expect(() =>
      resolveInspectTarget("./lol", { cwd: DIR, catalog, pulled: [] }),
    ).toThrow("no layer or agent at ./lol");
  });
});

test("pulled cards use the common inspect headings", () => {
  const output = formatPulledInspect(card());
  expect(output).toContain("=== agent: pulled ===");
  expect(output).toContain("source: pulled image");
  expect(output).toContain("image: https://repo.test/agents/pulled@latest");
  expect(output).toContain("store path: /nix/store/pulled-root");
  expect(output).toContain("compose: base → pulled");
  expect(output).toContain("skills: skill");
  expect(output).toContain("mcp: server");
  expect(output).toContain("secrets: TOKEN");
  expect(output).toContain("sandbox:");
});

test("stack command is removed and inspect no longer requires a workspace", () => {
  expect(commandHelp("stack")).toBeUndefined();
  expect(commandHelp("inspect")).toContain("pulled");
  expect(commandHelp("inspect")).not.toContain("Needs a kit workspace");
});

test("pulled image refs bypass RIG_ROOT evaluation", async () => {
  const dataDir = join(DIR, "data");
  mkdirSync(dataDir, { recursive: true });
  const db = openRigDb(dataDir);
  const pulledCard = card();
  recordPulledImage(db, {
    image: pulledCard.image,
    card: pulledCard,
    storePath: pulledCard.storePath,
    cacheUrl: "https://repo.test/cache",
    fetched: [],
    reused: [],
  });
  db.close();
  const previousData = process.env.RIG_DATA_DIR;
  const previousRoot = process.env.RIG_ROOT;
  process.env.RIG_DATA_DIR = dataDir;
  process.env.RIG_ROOT = join(DIR, "missing-workspace");
  try {
    await expect(inspectTarget(process.env.RIG_ROOT, "pulled@latest")).resolves.toBeUndefined();
  } finally {
    if (previousData === undefined) delete process.env.RIG_DATA_DIR;
    else process.env.RIG_DATA_DIR = previousData;
    if (previousRoot === undefined) delete process.env.RIG_ROOT;
    else process.env.RIG_ROOT = previousRoot;
  }
});
