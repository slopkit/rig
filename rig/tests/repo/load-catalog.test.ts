import { describe, expect, test } from "bun:test";
import type { S3Client } from "bun";
import { loadCatalog } from "../../src/lib/publish.ts";
import type { RepoCatalog } from "../../src/lib/card.ts";

function fakeS3(text: string | null): S3Client {
  return {
    write: async () => {},
    file: () => ({
      exists: async () => text !== null,
      text: async () => text ?? "",
    }),
  } as unknown as S3Client;
}

const foreign: RepoCatalog = {
  repo: "https://repo.slopkit.dev",
  updatedAt: "2026-01-01T00:00:00.000Z",
  agents: [
    {
      kind: "agent",
      name: "third-party",
      latest: "latest",
      description: "external",
      image: "https://repo.slopkit.dev/agents/third-party@latest",
      avatarUrl: "avatar.svg",
      sizeBytes: 1,
      pulls: 1,
      versions: [],
    },
  ],
  layers: [],
};

describe("loadCatalog", () => {
  test("prefers public HTTPS catalog when S3 read misses", async () => {
    const catalog = await loadCatalog(fakeS3(null), "https://repo.slopkit.dev", {
      fetchPublic: async () => JSON.stringify(foreign),
    });
    expect(catalog.agents.map((a) => a.name)).toEqual(["third-party"]);
  });

  test("falls back to S3 when public catalog is missing", async () => {
    const catalog = await loadCatalog(
      fakeS3(JSON.stringify(foreign)),
      "https://repo.slopkit.dev",
      { fetchPublic: async () => null },
    );
    expect(catalog.agents.map((a) => a.name)).toEqual(["third-party"]);
  });

  test("returns empty catalog only when both public and S3 miss", async () => {
    const catalog = await loadCatalog(fakeS3(null), "https://repo.slopkit.dev", {
      fetchPublic: async () => null,
    });
    expect(catalog.agents).toEqual([]);
    expect(catalog.layers).toEqual([]);
    expect(catalog.repo).toBe("https://repo.slopkit.dev");
  });
});
