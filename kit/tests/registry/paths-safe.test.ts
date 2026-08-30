import { describe, expect, test } from "bun:test";
import { mkdirSync, writeFileSync, rmSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { parseLayerRef, pullLayer, type KitConfig } from "../../src/lib/registry.ts";
import { safeJoin, assertSafeSegment } from "../../src/lib/paths-safe.ts";

describe("path safety", () => {
  test("assertSafeSegment rejects traversal", () => {
    expect(() => assertSafeSegment("layer name", "../../etc")).toThrow(/invalid/);
    expect(() => parseLayerRef("local/../../outside@latest")).toThrow(/invalid/);
  });

  test("safeJoin rejects .. segments", () => {
    const root = "/tmp/kit-safe-root";
    expect(() => safeJoin(root, "../../etc/passwd")).toThrow(/escapes/);
  });

  test("HTTP pull rejects escaping manifest paths", async () => {
    const cache = join(tmpdir(), `kit-http-pull-${process.pid}`);
    rmSync(cache, { recursive: true, force: true });
    mkdirSync(cache, { recursive: true });

    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("manifest.json")) {
        return new Response(JSON.stringify({ files: ["../../../pwned.txt"] }), {
          status: 200,
        });
      }
      return new Response("pwn", { status: 200 });
    }) as typeof fetch;

    const cfg: KitConfig = {
      registries: {
        remote: { layers: { baseUrl: "https://example.test/layers" } },
      },
    };
    try {
      await expect(pullLayer("remote/demo@latest", cfg, cache)).rejects.toThrow(
        /rejected|escapes/,
      );
      expect(existsSync(join(cache, "pwned.txt"))).toBe(false);
      expect(existsSync("/tmp/pwned.txt")).toBe(false);
    } finally {
      globalThis.fetch = originalFetch;
      rmSync(cache, { recursive: true, force: true });
    }
  });

  test("HTTP pull writes allowed relative files", async () => {
    const cache = join(tmpdir(), `kit-http-ok-${process.pid}`);
    rmSync(cache, { recursive: true, force: true });
    mkdirSync(cache, { recursive: true });

    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("manifest.json")) {
        return new Response(JSON.stringify({ files: ["default.nix"] }), { status: 200 });
      }
      return new Response("{ }", { status: 200 });
    }) as typeof fetch;

    const cfg: KitConfig = {
      registries: {
        remote: { layers: { baseUrl: "https://example.test/layers" } },
      },
    };
    try {
      const dest = await pullLayer("remote/demo@latest", cfg, cache);
      expect(readFileSync(join(dest, "default.nix"), "utf8")).toBe("{ }");
    } finally {
      globalThis.fetch = originalFetch;
      rmSync(cache, { recursive: true, force: true });
    }
  });
});
