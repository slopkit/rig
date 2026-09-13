import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import {
  cacheObjectPrefix,
  cacheUrl,
  defaultNixCacheDir,
  nixCopyFromBinaryCache,
  nixCopyFromCacheArgs,
  nixCopyToBinaryCache,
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
      "--log-format",
      "internal-json",
      "-v",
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

  test("realizes several store paths in one nix copy", () => {
    expect(
      nixCopyFromCacheArgs("https://repo.slopkit.dev/cache", "/data/store", [
        "/nix/store/ccc-kit-agent-deepwriter-root",
        "/nix/store/ddd-kit-agent-deepwriter",
      ]),
    ).toEqual([
      "nix",
      "--extra-experimental-features",
      "nix-command flakes",
      "--log-format",
      "internal-json",
      "-v",
      "copy",
      "--option",
      "require-sigs",
      "false",
      "--from",
      "https://repo.slopkit.dev/cache",
      "--to",
      "local?root=/data/store",
      "/nix/store/ccc-kit-agent-deepwriter-root",
      "/nix/store/ddd-kit-agent-deepwriter",
    ]);
  });
});

describe("defaultNixCacheDir", () => {
  test("uses $XDG_CACHE_HOME/rig/nix-cache", () => {
    expect(defaultNixCacheDir({ XDG_CACHE_HOME: "/tmp/xdg-cache" })).toBe(
      "/tmp/xdg-cache/rig/nix-cache",
    );
  });

  test("uses $RIG_NIX_CACHE_DIR when set", () => {
    expect(
      defaultNixCacheDir({
        RIG_NIX_CACHE_DIR: "/var/cache/rig-nix",
        XDG_CACHE_HOME: "/tmp/xdg-cache",
      }),
    ).toBe("/var/cache/rig-nix");
  });

  test("falls back to ~/.cache/rig/nix-cache", () => {
    expect(defaultNixCacheDir({})).toBe(
      join(homedir(), ".cache", "rig", "nix-cache"),
    );
  });
});

const STORE_HASH = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const STORE_PATH = `/nix/store/${STORE_HASH}-git`;

describe("nixCopyToBinaryCache", () => {
  test("invokes nix copy when the dest cache does not have the store path", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-nix-cache-miss-"));
    const ran: string[][] = [];
    try {
      await nixCopyToBinaryCache(dir, [STORE_PATH], () => {}, {
        run: async (argv) => {
          ran.push(argv);
        },
      });
      expect(ran).toEqual([nixCopyToCacheArgs(dir, [STORE_PATH])]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("does not invoke nix copy when every store path already has a narinfo", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-nix-cache-hit-"));
    const ran: string[][] = [];
    try {
      mkdirSync(join(dir, "nar"));
      writeFileSync(
        join(dir, `${STORE_HASH}.narinfo`),
        `StorePath: ${STORE_PATH}\nURL: nar/git.nar.xz\n`,
      );
      writeFileSync(join(dir, "nar/git.nar.xz"), "nar-bytes");
      await nixCopyToBinaryCache(dir, [STORE_PATH], () => {}, {
        run: async (argv) => {
          ran.push(argv);
        },
      });
      expect(ran).toEqual([]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("invokes nix copy when a referenced narinfo is missing", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-nix-cache-partial-"));
    const ran: string[][] = [];
    const dep = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    try {
      mkdirSync(join(dir, "nar"));
      writeFileSync(
        join(dir, `${STORE_HASH}.narinfo`),
        `StorePath: ${STORE_PATH}\nURL: nar/git.nar.xz\nReferences: ${STORE_HASH} ${dep}\n`,
      );
      writeFileSync(join(dir, "nar/git.nar.xz"), "nar-bytes");
      await nixCopyToBinaryCache(dir, [STORE_PATH], () => {}, {
        run: async (argv) => {
          ran.push(argv);
        },
      });
      expect(ran).toEqual([nixCopyToCacheArgs(dir, [STORE_PATH])]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("nixCopyFromBinaryCache", () => {
  test("skips nix copy when the dest store already has the path", async () => {
    const dest = mkdtempSync(join(tmpdir(), "rig-nix-from-hit-"));
    const ran: string[][] = [];
    try {
      const realized = await nixCopyFromBinaryCache(
        "https://repo.slopkit.dev/cache",
        dest,
        STORE_PATH,
        () => {},
        {
          exists: (path) =>
            path === join(dest, "nix", "store", `${STORE_HASH}-git`),
          run: async (argv) => {
            ran.push(argv);
          },
        },
      );
      expect(realized).toBe(join(dest, "nix", "store", `${STORE_HASH}-git`));
      expect(ran).toEqual([]);
    } finally {
      rmSync(dest, { recursive: true, force: true });
    }
  });

  test("forwards download progress from the runner", async () => {
    const dest = mkdtempSync(join(tmpdir(), "rig-nix-from-progress-"));
    const seen: { doneBytes: number; expectedBytes: number }[] = [];
    try {
      await nixCopyFromBinaryCache(
        "https://repo.slopkit.dev/cache",
        dest,
        STORE_PATH,
        () => {},
        {
          exists: () => false,
          onProgress: (progress) => seen.push(progress),
          run: async (_argv, onProgress) => {
            onProgress?.({ doneBytes: 10, expectedBytes: 20 });
          },
        },
      );
      expect(seen).toEqual([{ doneBytes: 10, expectedBytes: 20 }]);
    } finally {
      rmSync(dest, { recursive: true, force: true });
    }
  });

  test("invokes nix copy when the dest store is missing the path", async () => {
    const dest = mkdtempSync(join(tmpdir(), "rig-nix-from-miss-"));
    const ran: string[][] = [];
    try {
      const realized = await nixCopyFromBinaryCache(
        "https://repo.slopkit.dev/cache",
        dest,
        STORE_PATH,
        () => {},
        {
          exists: () => false,
          run: async (argv) => {
            ran.push(argv);
          },
        },
      );
      expect(realized).toBe(join(dest, "nix", "store", `${STORE_HASH}-git`));
      expect(ran).toEqual([
        nixCopyFromCacheArgs(
          "https://repo.slopkit.dev/cache",
          dest,
          STORE_PATH,
        ),
      ]);
    } finally {
      rmSync(dest, { recursive: true, force: true });
    }
  });

  test("copies only missing store paths in one nix invocation", async () => {
    const dest = mkdtempSync(join(tmpdir(), "rig-nix-from-batch-"));
    const ran: string[][] = [];
    const home = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-home";
    try {
      const realized = await nixCopyFromBinaryCache(
        "https://repo.slopkit.dev/cache",
        dest,
        [STORE_PATH, home],
        () => {},
        {
          exists: (path) => path.endsWith(`${STORE_HASH}-git`),
          run: async (argv) => {
            ran.push(argv);
          },
        },
      );
      expect(realized).toBe(join(dest, "nix", "store", `${STORE_HASH}-git`));
      expect(ran).toEqual([
        nixCopyFromCacheArgs("https://repo.slopkit.dev/cache", dest, [home]),
      ]);
    } finally {
      rmSync(dest, { recursive: true, force: true });
    }
  });
});
