import { describe, expect, test } from "bun:test";
import {
  catalogPublishImages,
  parsePublishArgs,
  publishAll,
  retargetCard,
} from "../../src/lib/publish.ts";
import type { ArtifactCard } from "../../src/lib/card.ts";

describe("parsePublishArgs", () => {
  test("keeps a single image publish", () => {
    expect(parsePublishArgs(["https://repo.slopkit.dev/agents/deepwriter@latest"])).toEqual({
      mode: "one",
      image: "https://repo.slopkit.dev/agents/deepwriter@latest",
    });
  });

  test("parses --all with default latest tag", () => {
    expect(parsePublishArgs(["--all", "https://repo.slopkit.dev"])).toEqual({
      mode: "all",
      repo: "https://repo.slopkit.dev",
      tags: ["latest"],
    });
  });

  test("parses --all with --tag=value", () => {
    expect(
      parsePublishArgs(["--all", "https://repo.slopkit.dev", "--tag=latest"]),
    ).toEqual({
      mode: "all",
      repo: "https://repo.slopkit.dev",
      tags: ["latest"],
    });
  });

  test("parses --all with multiple --tag values", () => {
    expect(
      parsePublishArgs([
        "--all",
        "https://repo.slopkit.dev",
        "--tag",
        "latest",
        "--tag",
        "ce3c9c7d",
      ]),
    ).toEqual({
      mode: "all",
      repo: "https://repo.slopkit.dev",
      tags: ["latest", "ce3c9c7d"],
    });
  });

  test("rejects --all without a repo", () => {
    expect(() => parsePublishArgs(["--all"])).toThrow(/--all requires a repository/);
  });

  test("rejects unknown flags", () => {
    expect(() =>
      parsePublishArgs(["https://repo.slopkit.dev/agents/deepwriter@latest", "--dry-run"]),
    ).toThrow(/Unknown option '--dry-run'/);
  });

  test("parses --system for a cross publish", () => {
    expect(
      parsePublishArgs([
        "https://repo.slopkit.dev/agents/deepwriter@latest",
        "--system",
        "aarch64-linux",
      ]),
    ).toEqual({
      mode: "one",
      image: "https://repo.slopkit.dev/agents/deepwriter@latest",
      system: "aarch64-linux",
    });
  });
});

describe("catalogPublishImages", () => {
  test("publishes each layer/agent once (tags applied on change, not per URL)", () => {
    expect(
      catalogPublishImages(
        "https://repo.slopkit.dev",
        ["latest", "abc1234"],
        [{ name: "base" }, { name: "git" }],
        [{ name: "deepwriter" }],
      ),
    ).toEqual([
      "https://repo.slopkit.dev/layers/base@latest",
      "https://repo.slopkit.dev/layers/git@latest",
      "https://repo.slopkit.dev/agents/deepwriter@latest",
    ]);
  });
});

describe("publishAll", () => {
  test("walks the catalog once per name and forwards all tags", async () => {
    const published: Array<{ image: string; tags: string[] }> = [];
    const results = await publishAll(
      "/kit",
      "https://repo.slopkit.dev",
      ["latest", "abc1234"],
      {
        listLayers: async () => [{ name: "base", description: "", path: "" }],
        listAgents: async () => [{ name: "deepwriter", compose: [], path: "" }],
        publishImage: async (_root, image, tags) => {
          published.push({ image, tags });
          return {
            image,
            website: image,
            storePath: "/nix/store/fake",
            cacheUrl: "https://repo.slopkit.dev/cache",
            uploaded: 0,
            layersPublished: [],
          };
        },
      },
    );
    expect(published).toEqual([
      {
        image: "https://repo.slopkit.dev/layers/base@latest",
        tags: ["latest", "abc1234"],
      },
      {
        image: "https://repo.slopkit.dev/agents/deepwriter@latest",
        tags: ["latest", "abc1234"],
      },
    ]);
    expect(results).toHaveLength(2);
  });
});

describe("retargetCard", () => {
  const base = {
    kind: "agent" as const,
    name: "agency-scaffolder",
    tag: "abc",
    description: "",
    repo: "https://repo.slopkit.dev",
    image: "https://repo.slopkit.dev/agents/agency-scaffolder@abc",
    compose: [],
    depends: [],
    layers: [],
    secrets: [],
    skills: [],
    mcp: [],
    sandbox: { networkAllow: 0, writeAllow: 0 },
    sizeBytes: 1,
    sizeMiB: 0,
    pulls: 0,
    versions: [],
    publishedAt: "2026-09-11T00:00:00.000Z",
    pullCommand: "rig pull x",
    runCommands: [{ label: "Pull", command: "rig pull x" }],
  } satisfies Partial<ArtifactCard> as ArtifactCard;

  test("keeps an external agent.avatar URL", () => {
    const card = retargetCard(
      { ...base, avatarUrl: "https://agency.slopkit.dev/avatars/richard.png" },
      {
        repo: "https://repo.slopkit.dev",
        kind: "agent",
        name: "agency-scaffolder",
        tag: "latest",
      },
    );
    expect(card.avatarUrl).toBe("https://agency.slopkit.dev/avatars/richard.png");
    expect(card.tag).toBe("latest");
  });

  test("rewrites a repo-hosted avatar onto the new tag prefix", () => {
    const card = retargetCard(
      {
        ...base,
        avatarUrl: "https://repo.slopkit.dev/agents/agency-scaffolder@abc/avatar.svg",
      },
      {
        repo: "https://repo.slopkit.dev",
        kind: "agent",
        name: "agency-scaffolder",
        tag: "latest",
      },
    );
    expect(card.avatarUrl).toBe(
      "https://repo.slopkit.dev/agents/agency-scaffolder@latest/avatar.svg",
    );
  });
});
