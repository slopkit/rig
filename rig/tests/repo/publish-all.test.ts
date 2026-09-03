import { describe, expect, test } from "bun:test";
import {
  catalogPublishImages,
  parsePublishArgs,
  publishAll,
} from "../../src/lib/publish.ts";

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
});

describe("catalogPublishImages", () => {
  test("publishes layers before agents, each name at every tag", () => {
    expect(
      catalogPublishImages(
        "https://repo.slopkit.dev",
        ["latest", "abc1234"],
        [{ name: "base" }, { name: "git" }],
        [{ name: "deepwriter" }],
      ),
    ).toEqual([
      "https://repo.slopkit.dev/layers/base@latest",
      "https://repo.slopkit.dev/layers/base@abc1234",
      "https://repo.slopkit.dev/layers/git@latest",
      "https://repo.slopkit.dev/layers/git@abc1234",
      "https://repo.slopkit.dev/agents/deepwriter@latest",
      "https://repo.slopkit.dev/agents/deepwriter@abc1234",
    ]);
  });
});

describe("publishAll", () => {
  test("walks the catalog and publishes each image", async () => {
    const published: string[] = [];
    const results = await publishAll("/kit", "https://repo.slopkit.dev", ["latest"], {
      listLayers: async () => [{ name: "base", description: "", path: "" }],
      listAgents: async () => [{ name: "deepwriter", stack: [], path: "" }],
      publishImage: async (_root, image) => {
        published.push(image);
        return {
          image,
          website: image,
          storePath: "/nix/store/fake",
          cacheUrl: "https://repo.slopkit.dev/cache",
          uploaded: 0,
          layersPublished: [],
        };
      },
    });
    expect(published).toEqual([
      "https://repo.slopkit.dev/layers/base@latest",
      "https://repo.slopkit.dev/agents/deepwriter@latest",
    ]);
    expect(results).toHaveLength(2);
  });
});
