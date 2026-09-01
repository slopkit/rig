import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { assertSafeSegment, safeJoin } from "../../src/lib/paths-safe.ts";
import {
  parseLayerRef,
  pullLayer,
  type KitConfig,
  FLAKE_REF_FILE,
} from "../../src/lib/registry.ts";

describe("path safety", () => {
  test("assertSafeSegment rejects traversal", () => {
    expect(() => assertSafeSegment("x", "..")).toThrow();
    expect(() => assertSafeSegment("x", "a/b")).toThrow();
  });

  test("safeJoin rejects .. segments", () => {
    expect(() => safeJoin("/tmp/base", "..", "etc")).toThrow();
  });

  test("HTTP pull rejects non-flake-ref payloads", async () => {
    const cache = join(tmpdir(), `kit-http-pull-${process.pid}`);
    rmSync(cache, { recursive: true, force: true });
    mkdirSync(cache, { recursive: true });

    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const u = String(input);
      if (u.endsWith(`/${FLAKE_REF_FILE}`)) {
        return new Response(JSON.stringify({ files: ["../../pwned.txt"] }), {
          status: 200,
        });
      }
      return new Response("nope", { status: 404 });
    }) as typeof fetch;

    try {
      const cfg: KitConfig = {
        registries: {
          remote: { layers: { baseUrl: "https://example.test/layers" } },
        },
        repositories: [],
      };
      await expect(pullLayer("remote/demo@latest", cfg, cache)).rejects.toThrow(
        /invalid|flake/i,
      );
      expect(existsSync(join(cache, "pwned.txt"))).toBe(false);
    } finally {
      globalThis.fetch = originalFetch;
      rmSync(cache, { recursive: true, force: true });
    }
  });

  test("HTTP pull accepts flake-ref.json url", async () => {
    const cache = join(tmpdir(), `kit-http-ok-${process.pid}`);
    rmSync(cache, { recursive: true, force: true });
    mkdirSync(cache, { recursive: true });

    // Use a real local path flake so metadata succeeds after HTTP returns the url.
    const layer = join(cache, "upstream");
    mkdirSync(layer, { recursive: true });
    const { writeFileSync } = await import("node:fs");
    writeFileSync(
      join(layer, "flake.nix"),
      `{ description = "t"; outputs = { self }: { kitLayers.t = { ... }: {}; }; }\n`,
    );

    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const u = String(input);
      if (u.includes(FLAKE_REF_FILE)) {
        return new Response(
          JSON.stringify({
            kind: "flake",
            url: `path:${layer}`,
            locked: {},
            registry: "remote",
            name: "demo",
            tag: "latest",
            resolvedAt: new Date().toISOString(),
          }),
          { status: 200 },
        );
      }
      return new Response("no", { status: 404 });
    }) as typeof fetch;

    try {
      const cfg: KitConfig = {
        registries: {
          remote: { layers: { baseUrl: "https://example.test/layers" } },
        },
        repositories: [],
      };
      const dest = await pullLayer("remote/demo@latest", cfg, join(cache, "out"));
      expect(existsSync(join(dest, FLAKE_REF_FILE))).toBe(true);
      const body = readFileSync(join(dest, FLAKE_REF_FILE), "utf8");
      expect(body).toContain("path:");
    } finally {
      globalThis.fetch = originalFetch;
      rmSync(cache, { recursive: true, force: true });
    }
  });
});
