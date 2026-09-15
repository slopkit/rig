import { afterEach, describe, expect, test } from "bun:test";
import { pullImage, validateCardFlakeUrl } from "../../src/lib/pull-image.ts";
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
    compose: layers.map((l) => l.name),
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
    system: "x86_64-linux",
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
    const result = await pullImage("alpha@1.0.0", cfg, { kind: "agent", system: "x86_64-linux" });
    expect(result.storePath).toBe(agentRoot);
    expect(result.cacheUrl).toBe("https://cache.test/cache");
    expect(downloads.every((u) => !u.includes("/nars/") && !u.includes("/nar/"))).toBe(true);
  });

  test("pulls a package-less layer card without a storePath", async () => {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/layers/unslop@") && url.endsWith("card.json")) {
        const layerCard: ArtifactCard = {
          kind: "layer",
          name: "unslop",
          tag: "latest",
          description: "pstack unslop",
          repo: "https://cache.test",
          image: "https://cache.test/layers/unslop@latest",
          avatarUrl: "avatar.png",
          compose: [],
          depends: [],
          layers: [],
          secrets: [],
          skills: ["unslop"],
          mcp: [],
          sandbox: { networkAllow: 0, writeAllow: 0 },
          system: "x86_64-linux",
          cacheUrl: "https://cache.test/cache",
          sizeBytes: 0,
          sizeMiB: 0,
          pulls: 1,
          versions: [],
          publishedAt: new Date().toISOString(),
          pullCommand: "rig pull",
        };
        return new Response(JSON.stringify(layerCard));
      }
      return new Response("missing", { status: 404 });
    }) as typeof fetch;

    const cfg: KitConfig = { registries: {}, repositories: ["https://cache.test"] };
    const result = await pullImage("unslop@latest", cfg, { kind: "layer", system: "x86_64-linux" });
    expect(result.card.name).toBe("unslop");
    expect(result.storePath).toBeUndefined();
  });

  test("prefetches a published layer archive and keeps its Nix lock", async () => {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/layers/git@latest") && url.endsWith("card.json")) {
        return new Response(JSON.stringify({
          ...card("git", []),
          kind: "layer",
          storePath: undefined,
          flake: {
            url: "https://cache.test/layers/git@latest/flake.tar.gz",
            narHash: "sha256-locked",
          },
        }));
      }
      return new Response("missing", { status: 404 });
    }) as typeof fetch;
    let requested: string | undefined;
    const result = await pullImage("git@latest", {
      registries: {},
      repositories: ["https://cache.test"],
    }, {
      kind: "layer",
      prefetchFlake: async (flake) => {
        requested = flake.url;
        return "/nix/store/locked-source";
      },
    });
    expect(requested).toBe("https://cache.test/layers/git@latest/flake.tar.gz");
    expect(result.flakePath).toBe("/nix/store/locked-source");
  });

  test("rejects non-published archive locations", () => {
    expect(() => validateCardFlakeUrl("path:/tmp/layer")).toThrow(/invalid layer flake archive URL/);
    expect(() => validateCardFlakeUrl("https:///layers/git@latest/flake.tar.gz")).toThrow(
      /invalid layer flake archive URL/,
    );
    expect(() => validateCardFlakeUrl("https://cache.test/layers/git@latest/flake.nix")).toThrow(
      /invalid layer flake archive URL/,
    );
  });

  test("still rejects an agent card with no storePath", async () => {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/agents/alpha@") && url.endsWith("card.json")) {
        return new Response(JSON.stringify({ ...card("alpha", []), storePath: undefined }));
      }
      return new Response("missing", { status: 404 });
    }) as typeof fetch;

    const cfg: KitConfig = { registries: {}, repositories: ["https://cache.test"] };
    await expect(pullImage("alpha@1.0.0", cfg, { kind: "agent", system: "x86_64-linux" })).rejects.toThrow(
      /has no storePath|no x86_64-linux closure/,
    );
  });

  test("refuses an x86-only agent on aarch64 instead of emulating it", async () => {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/agents/alpha@") && url.endsWith("card.json")) {
        return new Response(JSON.stringify(card("alpha", [{ name: "git", storePath: gitRoot }])));
      }
      return new Response("missing", { status: 404 });
    }) as typeof fetch;

    const cfg: KitConfig = { registries: {}, repositories: ["https://cache.test"] };
    await expect(pullImage("alpha@1.0.0", cfg, { kind: "agent", system: "aarch64-linux" })).rejects.toThrow(
      /no aarch64-linux closure/,
    );
  });
});
