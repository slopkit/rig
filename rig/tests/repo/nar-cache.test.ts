import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  dedupeByNarHash,
  hasNar,
  putNar,
  sha256Nar,
} from "../../src/lib/nar-cache.ts";

describe("nar cache", () => {
  test("stores once by content hash", () => {
    const dir = join(tmpdir(), `kit-nar-${process.pid}-${Date.now()}`);
    mkdirSync(dir, { recursive: true });
    try {
      const bytes = new TextEncoder().encode("layer-git-v1");
      const hash = putNar(dir, bytes);
      expect(hash).toBe(sha256Nar(bytes));
      expect(hasNar(dir, hash)).toBe(true);
      const again = putNar(dir, bytes, hash);
      expect(again).toBe(hash);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("dedupes layer refs by narHash", () => {
    const a = { name: "git", narHash: "sha256-aaa" };
    const b = { name: "git-from-other-agent", narHash: "sha256-aaa" };
    const c = { name: "shell", narHash: "sha256-bbb" };
    expect(dedupeByNarHash([a, b, c])).toEqual([a, c]);
  });
});
