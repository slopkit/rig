import { afterEach, describe, expect, test } from "bun:test";
import { pullImage } from "../../src/lib/pull-image.ts";
import type { ArtifactCard } from "../../src/lib/card.ts";
import type { KitConfig } from "../../src/lib/registry.ts";

const gitRoot = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-kit-layer-git-root";
const agentRoot = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-agent-alpha-root";

function card(name: string, layers: { name: string; storePath: string }[]): ArtifactCard {
  return {
    kind: "agent",
    name,
    tag: "1.0.0",
    description: name,
    repo: "https://cache.test",
    image: `https://cache.test/agents/${name}@1.0.0`,
    avatarUrl: "avatar.png",
    stack: layers.map((l) => l.name),
    depends: [],
    layers: layers.map((l) => ({
      name: l.name,
      tag: "1.0.0",
      image: `https://cache.test/layers/${l.name}@1.0.0`,
      cardUrl: "",
      storePath: l.storePath,
    })),
    secrets: [],
    skills: [],
    mcp: [],
    sandbox: { networkAllow: 0, writeAllow: 0 },
    storePath: agentRoot,
    cacheUrl: "https://cache.test/cache",
    sizeBytes: 1,
    sizeMiB: 0,
    pulls: 1,
    versions: [],
    publishedAt: new Date().toISOString(),
    pullCommand: "rig pull",
  };
}

describe("pull binary cache card", () => {
  const originalFetch = globalThis.fetch;

  afterEach(() => {
    globalThis.fetch = originalFetch;
  });

  test("returns storePath and cache URL without downloading NARs", async () => {
    const downloads: string[] = [];
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      downloads.push(url);
      if (url.includes("/agents/alpha@") && url.endsWith("card.json")) {
        return new Response(JSON.stringify(card("alpha", [{ name: "git", storePath: gitRoot }])));
      }
      return new Response("missing", { status: 404 });
    }) as typeof fetch;

    const cfg: KitConfig = { registries: {}, repositories: ["https://cache.test"] };
    const result = await pullImage("alpha@1.0.0", cfg, { kind: "agent" });
    expect(result.storePath).toBe(agentRoot);
    expect(result.cacheUrl).toBe("https://cache.test/cache");
    expect(downloads.every((u) => !u.includes("/nars/") && !u.includes("/nar/"))).toBe(true);
  });
});
