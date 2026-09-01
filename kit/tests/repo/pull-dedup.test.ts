import { afterEach, describe, expect, test } from "bun:test";
import { rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { pullImage } from "../../src/lib/pull-image.ts";
import { putNar, sha256Nar } from "../../src/lib/nar-cache.ts";
import type { ArtifactCard } from "../../src/lib/card.ts";
import type { KitConfig } from "../../src/lib/registry.ts";

const gitNar = new TextEncoder().encode("git-layer-nar");
const shellNar = new TextEncoder().encode("shell-layer-nar");
const agentNar = new TextEncoder().encode("agent-root-nar");
const gitHash = sha256Nar(gitNar);
const shellHash = sha256Nar(shellNar);
const agentHash = sha256Nar(agentNar);

function card(name: string, layers: { name: string; narHash: string }[]): ArtifactCard {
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
      narHash: l.narHash,
    })),
    secrets: [],
    skills: [],
    mcp: [],
    sandbox: { networkAllow: 0, writeAllow: 0 },
    narHash: agentHash,
    sizeBytes: agentNar.byteLength,
    sizeMiB: 0,
    pulls: 1,
    versions: [],
    publishedAt: new Date().toISOString(),
    pullCommand: "kit pull",
  };
}

describe("pull layer dedup", () => {
  const cache = join(tmpdir(), `kit-pull-${process.pid}`);
  const downloads: string[] = [];
  const originalFetch = globalThis.fetch;

  afterEach(() => {
    globalThis.fetch = originalFetch;
    rmSync(cache, { recursive: true, force: true });
    downloads.length = 0;
  });

  test("second agent reuses the same layer NAR", async () => {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      downloads.push(url);
      if (url.includes("/agents/alpha/") && url.endsWith("card.json")) {
        return new Response(JSON.stringify(card("alpha", [
          { name: "git", narHash: gitHash },
          { name: "shell", narHash: shellHash },
        ])));
      }
      if (url.includes("/agents/beta/") && url.endsWith("card.json")) {
        return new Response(JSON.stringify(card("beta", [
          { name: "git", narHash: gitHash },
        ])));
      }
      if (url.includes("nars/")) {
        const bodies: Record<string, Uint8Array> = {
          [gitHash]: gitNar,
          [shellHash]: shellNar,
          [agentHash]: agentNar,
        };
        for (const [hash, body] of Object.entries(bodies)) {
          const { narHashToFileStem } = await import("../../src/lib/nar-cache.ts");
          if (url.includes(narHashToFileStem(hash))) {
            return new Response(body);
          }
        }
      }
      return new Response("missing", { status: 404 });
    }) as typeof fetch;

    const cfg: KitConfig = { registries: {}, repositories: ["https://cache.test"] };

    const first = await pullImage("alpha@1.0.0", cfg, { cacheDir: cache });
    expect(first.fetched.length).toBe(3);
    expect(first.reused.length).toBe(0);

    const second = await pullImage("beta@1.0.0", cfg, { cacheDir: cache });
    expect(second.reused).toContain(gitHash);
    expect(second.reused).toContain(agentHash);
    expect(second.fetched.every((h) => h !== gitHash)).toBe(true);
  });

  test("putNar before pull skips the download", async () => {
    putNar(cache, gitNar);
    let narGets = 0;
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("card.json")) {
        return new Response(JSON.stringify(card("solo", [{ name: "git", narHash: gitHash }])));
      }
      if (url.includes("nars/")) {
        narGets++;
        return new Response(url.includes("git") ? gitNar : agentNar);
      }
      return new Response("x", { status: 404 });
    }) as typeof fetch;

    const cfg: KitConfig = {
      registries: {},
      repositories: [],
    };
    const result = await pullImage("https://cache.test/agents/solo@1.0.0", cfg, { cacheDir: cache });
    expect(result.reused).toContain(gitHash);
    expect(narGets).toBeLessThan(3);
  });
});
