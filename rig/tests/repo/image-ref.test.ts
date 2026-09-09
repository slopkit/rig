import { describe, expect, test } from "bun:test";
import {
  formatImageRef,
  isSessionImageRef,
  objectPrefix,
  parseImageRef,
  publicObjectUrl,
  splitS3Repo,
  websiteUrl,
} from "../../src/lib/image-ref.ts";
import { isImagePullRef, resolveImageName } from "../../src/lib/pull-image.ts";
import { parseRepositoryList } from "../../src/lib/registry.ts";
import { formatPublishLine, formatPushBytes } from "../../src/lib/publish.ts";

describe("parseImageRef", () => {
  test("parses s3 agent image", () => {
    expect(parseImageRef("s3://cache/kit/agents/deepwriter@1.0.0")).toEqual({
      repo: "s3://cache/kit",
      kind: "agent",
      name: "deepwriter",
      tag: "1.0.0",
    });
  });

  test("parses host/name:tag as an https agent image", () => {
    expect(parseImageRef("repo.slopkit.dev/agency-developer:latest")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "agency-developer",
      tag: "latest",
    });
  });

  test("parses host/name:tag as a layer when kind is layer", () => {
    expect(parseImageRef("repo.slopkit.dev/base:latest", undefined, "layer")).toEqual({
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

  test("parses https slash website path as the image ref", () => {
    expect(parseImageRef("https://repo.slopkit.dev/agents/deepwriter/latest/")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
    expect(parseImageRef("https://repo.slopkit.dev/agents/deepwriter/latest")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
  });

  test("parses https @ image ref", () => {
    expect(parseImageRef("https://repo.slopkit.dev/agents/deepwriter@latest")).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
  });

  test("round-trips https format as the @ URL", () => {
    const ref = parseImageRef("https://repo.slopkit.dev/agents/deepwriter@latest");
    expect(formatImageRef(ref)).toBe("https://repo.slopkit.dev/agents/deepwriter@latest");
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

  test("custom-domain public URL is origin + key", () => {
    expect(publicObjectUrl("https://repo.slopkit.dev", "agents/deepwriter@latest")).toBe(
      "https://repo.slopkit.dev/agents/deepwriter@latest",
    );
  });
});

describe("websiteUrl / objectPrefix", () => {
  const ref = {
    repo: "https://repo.slopkit.dev",
    kind: "agent" as const,
    name: "deepwriter",
    tag: "latest",
  };

  test("object prefix is agents/name@tag, not a slash directory", () => {
    expect(objectPrefix(ref)).toBe("agents/deepwriter@latest");
    expect(objectPrefix({ repo: "s3://b/p", kind: "layer", name: "base", tag: "v1" })).toBe(
      "p/layers/base@v1",
    );
  });

  test("website URL is the @ image ref", () => {
    expect(websiteUrl(ref)).toBe("https://repo.slopkit.dev/agents/deepwriter@latest");
    expect(formatImageRef(ref)).toBe(websiteUrl(ref));
  });

  test("website URL for an s3 repo uses the public @ key", () => {
    expect(
      websiteUrl({ repo: "s3://my-bucket/kit", kind: "layer", name: "base", tag: "v1" }),
    ).toBe("https://my-bucket.s3.amazonaws.com/kit/layers/base@v1");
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

describe("formatPushBytes", () => {
  test("prints human sizes for NAR progress", () => {
    expect(formatPushBytes(512)).toBe("512 B");
    expect(formatPushBytes(1536)).toBe("1.5 KiB");
    expect(formatPushBytes(754 * 1024 * 1024)).toBe("754 MiB");
  });
});

describe("formatPublishLine", () => {
  test("prints one URL when the https image ref is the website path", () => {
    expect(
      formatPublishLine({
        website: "https://repo.slopkit.dev/agents/deepwriter@latest",
        image: "https://repo.slopkit.dev/agents/deepwriter@latest",
        storePath: "/nix/store/aaa-root",
        cacheUrl: "https://repo.slopkit.dev/cache",
        uploaded: 3,
        layersPublished: ["base"],
      }),
    ).toBe(
      "published https://repo.slopkit.dev/agents/deepwriter@latest storePath=/nix/store/aaa-root cache=https://repo.slopkit.dev/cache uploaded=3 layers=base",
    );
  });

  test("prints image= when the s3 identity differs from the website", () => {
    expect(
      formatPublishLine({
        website: "https://my-bucket.s3.amazonaws.com/agents/deepwriter@latest",
        image: "s3://my-bucket/agents/deepwriter@latest",
        storePath: "/nix/store/aaa-root",
        cacheUrl: "https://my-bucket.s3.amazonaws.com/cache",
        uploaded: 0,
        layersPublished: [],
      }),
    ).toBe(
      "published https://my-bucket.s3.amazonaws.com/agents/deepwriter@latest image=s3://my-bucket/agents/deepwriter@latest storePath=/nix/store/aaa-root cache=https://my-bucket.s3.amazonaws.com/cache uploaded=0 layers=(none new)",
    );
  });
});

describe("isSessionImageRef", () => {
  test("accepts repo URLs and name@tag", () => {
    expect(isSessionImageRef("https://repo.slopkit.dev/agents/deepwriter@latest")).toBe(true);
    expect(isSessionImageRef("repo.slopkit.dev/deepwriter:latest")).toBe(true);
    expect(isSessionImageRef("s3://bucket/agents/deepwriter@1")).toBe(true);
    expect(isSessionImageRef("deepwriter@latest")).toBe(true);
  });

  test("rejects catalog names", () => {
    expect(isSessionImageRef("deepwriter")).toBe(false);
    expect(isSessionImageRef("devops")).toBe(false);
    expect(isSessionImageRef("nope")).toBe(false);
  });
});

describe("resolveImageName", () => {
  const cfg = { registries: {}, repositories: ["https://repo.slopkit.dev"] };

  test("host/name:tag tries agent then layer (agency session refs)", () => {
    const refs = resolveImageName("repo.slopkit.dev/agency-developer:latest", cfg);
    expect(refs.map((r) => `${r.kind}:${r.name}`)).toEqual([
      "agent:agency-developer",
      "layer:agency-developer",
    ]);
  });

  test("https agents URL stays a single agent candidate", () => {
    const refs = resolveImageName(
      "https://repo.slopkit.dev/agents/agency-tester@latest",
      cfg,
    );
    expect(refs).toEqual([
      {
        repo: "https://repo.slopkit.dev",
        kind: "agent",
        name: "agency-tester",
        tag: "latest",
      },
    ]);
  });
});

describe("isImagePullRef", () => {
  const cfg = { registries: {}, repositories: ["https://repo.slopkit.dev"] };

  test("flags host/name:tag and flags, not --help", () => {
    expect(isImagePullRef("repo.slopkit.dev/agency-tester:latest", cfg)).toBe(true);
    expect(isImagePullRef("agency-tester@latest", cfg)).toBe(true);
    expect(isImagePullRef("--help", cfg)).toBe(false);
    expect(isImagePullRef("local/gitlab@latest", cfg)).toBe(false);
  });
});
