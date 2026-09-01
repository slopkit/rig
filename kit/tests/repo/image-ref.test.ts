import { describe, expect, test } from "bun:test";
import {
  formatImageRef,
  parseImageRef,
  publicObjectUrl,
  splitS3Repo,
} from "../../src/lib/image-ref.ts";
import { parseRepositoryList } from "../../src/lib/registry.ts";

describe("parseImageRef", () => {
  test("parses s3 agent image", () => {
    expect(parseImageRef("s3://cache/kit/agents/unslop-sample@1.0.0")).toEqual({
      repo: "s3://cache/kit",
      kind: "agent",
      name: "unslop-sample",
      tag: "1.0.0",
    });
  });

  test("parses https layer image", () => {
    const ref = parseImageRef("https://cache.example.com/layers/gitlab@latest");
    expect(ref.kind).toBe("layer");
    expect(ref.name).toBe("gitlab");
    expect(ref.repo).toBe("https://cache.example.com");
  });

  test("bare name needs fallback repo", () => {
    expect(() => parseImageRef("unslop-sample@1")).toThrow(/no repository/);
    expect(parseImageRef("unslop-sample@1", "s3://b")).toEqual({
      repo: "s3://b",
      kind: "agent",
      name: "unslop-sample",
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
