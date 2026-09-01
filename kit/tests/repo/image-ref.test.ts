import { describe, expect, test } from "bun:test";
import {
  formatImageRef,
  imageAliasKey,
  parseImageRef,
  publicObjectUrl,
  splitS3Repo,
  websiteUrl,
} from "../../src/lib/image-ref.ts";
import { parseRepositoryList } from "../../src/lib/registry.ts";
import { formatPublishLine } from "../../src/lib/publish.ts";

describe("parseImageRef", () => {
  test("parses s3 agent image", () => {
    expect(parseImageRef("s3://cache/kit/agents/deepwriter@1.0.0")).toEqual({
      repo: "s3://cache/kit",
      kind: "agent",
      name: "deepwriter",
      tag: "1.0.0",
    });
  });

  test("parses host/name:tag as an https layer image", () => {
    expect(parseImageRef("repo.slopkit.dev/base:latest")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "layer",
      name: "base",
      tag: "latest",
    });
  });

  test("parses host/name with an explicit default kind", () => {
    expect(parseImageRef("repo.slopkit.dev/deepwriter", undefined, "agent")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
  });

  test("parses host/agents/name without a scheme", () => {
    expect(parseImageRef("repo.slopkit.dev/agents/deepwriter")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
  });

  test("parses host/layers/name:tag without a scheme", () => {
    expect(parseImageRef("repo.slopkit.dev/layers/base:latest")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "layer",
      name: "base",
      tag: "latest",
    });
  });

  test("bare name needs fallback repo", () => {
    expect(() => parseImageRef("deepwriter@1")).toThrow(/no repository/);
    expect(parseImageRef("deepwriter@1", "s3://b")).toEqual({
      repo: "s3://b",
      kind: "agent",
      name: "deepwriter",
      tag: "1",
    });
  });

  test("round-trips format", () => {
    const ref = parseImageRef("s3://b/p/agents/devops@v2");
    expect(formatImageRef(ref)).toBe("s3://b/p/agents/devops@v2");
  });
});

describe("splitS3Repo / public URL", () => {
  test("splits bucket and prefix", () => {
    expect(splitS3Repo("s3://my-bucket/kit/v1")).toEqual({
      bucket: "my-bucket",
      bucketPrefix: "kit/v1",
    });
  });

  test("virtual-hosted HTTPS", () => {
    const split = splitS3Repo("https://my-bucket.s3.amazonaws.com/kit");
    expect(split.bucket).toBe("my-bucket");
    expect(split.bucketPrefix).toBe("kit");
  });

  test("public object URL", () => {
    expect(publicObjectUrl("s3://my-bucket", "nars/aa.nar")).toBe(
      "https://my-bucket.s3.amazonaws.com/nars/aa.nar",
    );
  });

  test("custom-domain public URL is origin + key, not the @ image ref", () => {
    expect(
      publicObjectUrl("https://repo.slopkit.dev", "agents/deepwriter/latest/index.html"),
    ).toBe("https://repo.slopkit.dev/agents/deepwriter/latest/index.html");
  });
});

describe("websiteUrl / imageAliasKey", () => {
  const ref = {
    repo: "https://repo.slopkit.dev",
    kind: "agent" as const,
    name: "deepwriter",
    tag: "latest",
  };

  test("website URL is the slash path that serves index.html", () => {
    expect(websiteUrl(ref)).toBe("https://repo.slopkit.dev/agents/deepwriter/latest/");
  });

  test("website URL for an s3 repo uses the public object host", () => {
    expect(
      websiteUrl({ repo: "s3://my-bucket/kit", kind: "layer", name: "base", tag: "v1" }),
    ).toBe("https://my-bucket.s3.amazonaws.com/kit/layers/base/v1/");
  });

  test("image alias key is the @ path browsers request from formatImageRef", () => {
    expect(imageAliasKey(ref)).toBe("agents/deepwriter@latest");
    expect(imageAliasKey({ repo: "s3://b/p", kind: "layer", name: "base", tag: "v1" })).toBe(
      "p/layers/base@v1",
    );
  });

  test("alias public URL equals the kit image ref", () => {
    expect(publicObjectUrl(ref.repo, imageAliasKey(ref))).toBe(formatImageRef(ref));
  });
});

describe("parseRepositoryList", () => {
  test("reads multiline array from user-global config.toml", () => {
    const list = parseRepositoryList(`
repositories = [
  "https://a.example",
  "s3://b",
]
`);
    expect(list).toEqual(["https://a.example", "s3://b"]);
  });
});

describe("formatPublishLine", () => {
  test("prints the website URL first, then the kit image ref", () => {
    expect(
      formatPublishLine({
        website: "https://repo.slopkit.dev/agents/deepwriter/latest/",
        image: "https://repo.slopkit.dev/agents/deepwriter@latest",
        narHash: "sha256-abc",
        uploadedNar: true,
        layersPublished: ["base"],
      }),
    ).toBe(
      "published https://repo.slopkit.dev/agents/deepwriter/latest/ image=https://repo.slopkit.dev/agents/deepwriter@latest narHash=sha256-abc nar=uploaded layers=base",
    );
  });
});
