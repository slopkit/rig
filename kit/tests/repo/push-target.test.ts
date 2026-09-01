import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import {
  isImageRepoRef,
  resolvePushImage,
} from "../../src/lib/image-ref.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("isImageRepoRef", () => {
  test("recognizes host/name image destinations", () => {
    expect(isImageRepoRef("repo.slopkit.dev/deepwriter")).toBe(true);
    expect(isImageRepoRef("repo.slopkit.dev/agents/deepwriter")).toBe(true);
    expect(isImageRepoRef("https://repo.slopkit.dev/agents/deepwriter@latest")).toBe(true);
    expect(isImageRepoRef("s3://bucket/agents/deepwriter@latest")).toBe(true);
  });

  test("leaves named kit.toml registries alone", () => {
    expect(isImageRepoRef("local/gitlab@latest")).toBe(false);
    expect(isImageRepoRef("kit/gitlab")).toBe(false);
    expect(isImageRepoRef("gitlab@v1")).toBe(false);
  });
});

describe("resolvePushImage", () => {
  test("agents/deepwriter → repo.slopkit.dev/deepwriter is an agent image", () => {
    expect(
      resolvePushImage(join(ROOT, "agents", "deepwriter"), "repo.slopkit.dev/deepwriter", ROOT),
    ).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
  });

  test("layers/base → repo.slopkit.dev/base:latest is a layer image", () => {
    expect(
      resolvePushImage(join(ROOT, "layers", "base"), "repo.slopkit.dev/base:latest", ROOT),
    ).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "layer",
      name: "base",
      tag: "latest",
    });
  });

  test("rejects a name mismatch between source dir and dest", () => {
    expect(() =>
      resolvePushImage(join(ROOT, "agents", "deepwriter"), "repo.slopkit.dev/devops", ROOT),
    ).toThrow(/deepwriter/);
  });
});
