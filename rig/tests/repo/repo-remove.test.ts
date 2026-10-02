import { describe, expect, test } from "bun:test";
import type { S3Client } from "bun";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { RepoCatalog } from "../../src/lib/card.ts";
import { removeRepoArtifact, resolveRepoRemoveTarget } from "../../src/lib/repo-remove.ts";

const REPO = "https://repo.slopkit.dev";

function catalog(): RepoCatalog {
  return {
    repo: REPO,
    updatedAt: "2026-01-01T00:00:00.000Z",
    agents: [
      {
        kind: "agent",
        name: "slack-agent",
        latest: "latest",
        description: "",
        image: `${REPO}/agents/slack-agent@latest`,
        avatarUrl: `${REPO}/agents/slack-agent@latest/avatar.svg`,
        sizeBytes: 0,
        pulls: 0,
        versions: [],
      },
    ],
    layers: [
      {
        kind: "layer",
        name: "secretGuard",
        latest: "abc123",
        description: "",
        image: `${REPO}/layers/secretGuard@abc123`,
        avatarUrl: `${REPO}/layers/secretGuard@abc123/avatar.svg`,
        sizeBytes: 0,
        pulls: 0,
        versions: [
          { tag: "latest", publishedAt: "2026-01-01T00:00:00.000Z", sizeBytes: 0, pulls: 0 },
          { tag: "abc123", publishedAt: "2026-01-01T00:00:00.000Z", sizeBytes: 0, pulls: 0 },
        ],
      },
      {
        kind: "layer",
        name: "base",
        latest: "latest",
        description: "",
        image: `${REPO}/layers/base@latest`,
        avatarUrl: `${REPO}/layers/base@latest/avatar.png`,
        sizeBytes: 0,
        pulls: 0,
        versions: [],
      },
    ],
  };
}

function fakeS3(deletes: string[], writes: string[]): S3Client {
  const cards: Record<string, string> = {
    "layers/secretGuard@latest/card.json": JSON.stringify({
      avatarUrl: `${REPO}/layers/secretGuard@latest/avatar.svg`,
      flake: { url: `${REPO}/layers/secretGuard@latest/flake.tar.gz` },
    }),
    "layers/secretGuard@abc123/card.json": JSON.stringify({
      avatarUrl: `${REPO}/layers/secretGuard@abc123/avatar.svg`,
      flake: { url: `${REPO}/layers/secretGuard@abc123/flake.tar.gz` },
    }),
  };
  return {
    delete: async (key: string) => {
      deletes.push(String(key));
    },
    write: async (key: string) => {
      writes.push(String(key));
    },
    file: (key: string) => {
      const k = String(key);
      return {
        exists: async () => k in cards,
        text: async () => cards[k] ?? "",
      };
    },
  } as unknown as S3Client;
}

describe("resolveRepoRemoveTarget", () => {
  const cat = catalog();

  test("parses a full image ref", () => {
    expect(resolveRepoRemoveTarget(`${REPO}/layers/secretGuard@latest`, REPO, cat)).toEqual({
      repo: REPO,
      kind: "layer",
      name: "secretGuard",
    });
  });

  test("parses a kind path against the default repo", () => {
    expect(resolveRepoRemoveTarget("agents/slack-agent", REPO, cat)).toEqual({
      repo: REPO,
      kind: "agent",
      name: "slack-agent",
    });
  });

  test("looks up a bare name across both kinds", () => {
    expect(resolveRepoRemoveTarget("secretGuard", REPO, cat)).toEqual({
      repo: REPO,
      kind: "layer",
      name: "secretGuard",
    });
    expect(resolveRepoRemoveTarget("slack-agent", REPO, cat)).toEqual({
      repo: REPO,
      kind: "agent",
      name: "slack-agent",
    });
  });

  test("rejects unknown names", () => {
    expect(() => resolveRepoRemoveTarget("nope", REPO, cat)).toThrow(/not found/);
  });

  test("rejects a name that is both a layer and an agent", () => {
    const both = catalog();
    both.agents.push({ ...both.layers[1]!, kind: "agent" });
    both.agents[both.agents.length - 1]!.name = "base";
    expect(() => resolveRepoRemoveTarget("base", REPO, both)).toThrow(/both/);
  });
});

describe("removeRepoArtifact", () => {
  test("deletes every tag's objects and drops the catalog entry", async () => {
    const deletes: string[] = [];
    const writes: string[] = [];
    const root = mkdtempSync(join(tmpdir(), "rig-repo-remove-"));
    const cat = catalog();
    try {
      const result = await removeRepoArtifact({
        root,
        client: fakeS3(deletes, writes),
        repo: REPO,
        kind: "layer",
        name: "secretGuard",
        catalog: cat,
      });

      expect(result.catalogEntryRemoved).toBe(true);
      expect(result.deleted.length).toBe(deletes.length);
      for (const key of [
        "layers/secretGuard@latest",
        "layers/secretGuard@latest/card.json",
        "layers/secretGuard@latest/avatar.svg",
        "layers/secretGuard@latest/flake.tar.gz",
        "layers/secretGuard@abc123",
        "layers/secretGuard@abc123/card.json",
        "layers/secretGuard@abc123/avatar.svg",
        "layers/secretGuard@abc123/flake.tar.gz",
      ]) {
        expect(deletes).toContain(key);
      }
      expect(cat.layers.map((e) => e.name)).toEqual(["base"]);
      expect(cat.agents.map((e) => e.name)).toEqual(["slack-agent"]);
      expect(writes).toContain("catalog.json");
      expect(writes).toContain("index.html");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("dry-run deletes nothing and keeps the catalog", async () => {
    const deletes: string[] = [];
    const writes: string[] = [];
    const root = mkdtempSync(join(tmpdir(), "rig-repo-remove-dry-"));
    const cat = catalog();
    try {
      const result = await removeRepoArtifact({
        root,
        client: fakeS3(deletes, writes),
        repo: REPO,
        kind: "layer",
        name: "secretGuard",
        catalog: cat,
        dryRun: true,
      });
      expect(result.dryRun).toBe(true);
      expect(deletes).toEqual([]);
      expect(writes).toEqual([]);
      expect(cat.layers.map((e) => e.name)).toEqual(["secretGuard", "base"]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
