import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ArtifactCard } from "../../src/lib/card.ts";
import {
  openRigDb,
  recordPulledImage,
} from "../../src/lib/local-images.ts";
import { resolveSessionAgent } from "../../src/lib/session-agent.ts";

const DIR = join(tmpdir(), `rig-session-agent-${process.pid}`);

function card(name: string, tag: string): ArtifactCard {
  return {
    kind: "agent",
    name,
    tag,
    description: name,
    repo: "https://repo.slopkit.dev",
    image: `https://repo.slopkit.dev/agents/${name}@${tag}`,
    avatarUrl: "avatar.png",
    compose: ["base"],
    depends: [],
    layers: [],
    secrets: [],
    skills: [],
    mcp: [],
    sandbox: { networkAllow: 0, writeAllow: 0 },
    storePath: "/nix/store/aaaa-root",
    cacheUrl: "https://repo.slopkit.dev/cache",
    sizeBytes: 1,
    sizeMiB: 0,
    pulls: 1,
    versions: [],
    publishedAt: new Date().toISOString(),
    pullCommand: "rig pull",
  };
}

function seedPulled(name: string, tag: string): string {
  mkdirSync(DIR, { recursive: true });
  const db = openRigDb(DIR);
  const c = card(name, tag);
  recordPulledImage(db, {
    image: c.image,
    card: c,
    storePath: c.storePath,
    cacheUrl: c.cacheUrl ?? "https://repo.slopkit.dev/cache",
    fetched: [],
    reused: [],
  });
  db.close();
  return c.image;
}

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

describe("resolveSessionAgent", () => {
  test("passes image refs through without a flake catalog", async () => {
    const image = "https://repo.slopkit.dev/agents/agency-developer@8381ec82";
    const resolved = await resolveSessionAgent(image, {
      root: "/tmp/not-a-kit",
      dataDir: DIR,
      flakeExists: () => false,
      evalCatalog: async () => {
        throw new Error("catalog should not run");
      },
    });
    expect(resolved).toEqual({
      source: "image",
      agent: image,
      image,
    });
  });

  test("resolves a pulled agent name when there is no local flake", async () => {
    const image = seedPulled("agency-developer", "8381ec82");
    const resolved = await resolveSessionAgent("agency-developer", {
      root: "/tmp/not-a-kit",
      dataDir: DIR,
      flakeExists: () => false,
      evalCatalog: async () => {
        throw new Error("catalog should not run");
      },
    });
    expect(resolved).toEqual({
      source: "pulled",
      agent: image,
      image: "agency-developer",
    });
  });

  test("does not nix-eval rig.catalog when the flake is missing", async () => {
    seedPulled("agency-developer", "8381ec82");
    let catalogCalls = 0;
    await resolveSessionAgent("agency-developer", {
      root: "/",
      dataDir: DIR,
      flakeExists: () => false,
      evalCatalog: async () => {
        catalogCalls++;
        throw new Error("nix eval .#rig.catalog failed: path '/' does not contain a 'flake.nix'");
      },
    });
    expect(catalogCalls).toBe(0);
  });

  test("unknown name without a flake is a pulled-agent miss, not a flake error", async () => {
    mkdirSync(DIR, { recursive: true });
    try {
      await resolveSessionAgent("agency-developer", {
        root: "/",
        dataDir: DIR,
        flakeExists: () => false,
        evalCatalog: async () => {
          throw new Error("nix eval .#rig.catalog failed: path '/' does not contain a 'flake.nix'");
        },
      });
      throw new Error("expected failure");
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      expect(msg).toContain("pulled agent not found");
      expect(msg).not.toContain("flake.nix");
      expect(msg).not.toContain("rig.catalog");
    }
  });

  test("prefers the local flake catalog when the agent exists there", async () => {
    seedPulled("deepwriter", "latest");
    const resolved = await resolveSessionAgent("deepwriter", {
      root: "/repo",
      dataDir: DIR,
      flakeExists: () => true,
      evalCatalog: async () => ({
        agents: { deepwriter: { name: "deepwriter", compose: ["base"] } },
      }),
    });
    expect(resolved).toEqual({
      source: "catalog",
      agent: "deepwriter",
      image: "deepwriter",
    });
  });

  test("falls back to a pulled image when the flake catalog does not know the name", async () => {
    const image = seedPulled("agency-developer", "8381ec82");
    const resolved = await resolveSessionAgent("agency-developer", {
      root: "/repo",
      dataDir: DIR,
      flakeExists: () => true,
      evalCatalog: async () => ({
        agents: { deepwriter: { name: "deepwriter", compose: ["base"] } },
      }),
    });
    expect(resolved.source).toBe("pulled");
    expect(resolved.agent).toBe(image);
  });
});
