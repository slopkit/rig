import { describe, expect, test } from "bun:test";
import {
  cacheObjectPrefix,
  cacheUrl,
  nixCopyFromCacheArgs,
  nixCopyToCacheArgs,
} from "../../src/lib/nix-cache.ts";

describe("nix binary cache", () => {
  test("puts the substituter under $repo/cache", () => {
    expect(cacheUrl("https://repo.slopkit.dev")).toBe(
      "https://repo.slopkit.dev/cache",
    );
    expect(cacheObjectPrefix("https://repo.slopkit.dev")).toBe("cache");
    expect(cacheObjectPrefix("s3://my-bucket/prefix")).toBe("prefix/cache");
  });

  test("copies store paths into a file:// binary cache", () => {
    expect(
      nixCopyToCacheArgs("/tmp/cache", [
        "/nix/store/aaa-git",
        "/nix/store/bbb-root",
      ]),
    ).toEqual([
      "nix",
      "--extra-experimental-features",
      "nix-command flakes",
      "copy",
      "--to",
      "file:///tmp/cache",
      "/nix/store/aaa-git",
      "/nix/store/bbb-root",
    ]);
  });

  test("realizes a path into a local store from the substituter", () => {
    expect(
      nixCopyFromCacheArgs(
        "https://repo.slopkit.dev/cache",
        "/data/store",
        "/nix/store/ccc-kit-agent-deepwriter-root",
      ),
    ).toEqual([
      "nix",
      "--extra-experimental-features",
      "nix-command flakes",
      "copy",
      "--option",
      "require-sigs",
      "false",
      "--from",
      "https://repo.slopkit.dev/cache",
      "--to",
      "local?root=/data/store",
      "/nix/store/ccc-kit-agent-deepwriter-root",
    ]);
  });
});
