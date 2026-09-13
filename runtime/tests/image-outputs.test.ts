import { describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import type { PullResult } from "../../rig/src/lib/pull-image.ts";
import {
  outputsFromUnpackedImage,
  resolveImageOutputs,
} from "../src/image-outputs.ts";

describe("outputsFromUnpackedImage", () => {
  test("treats a session root as root and home/agent as materialize", () => {
    const root = join(tmpdir(), `kit-img-root-${process.pid}`);
    rmSync(root, { recursive: true, force: true });
    mkdirSync(join(root, "bin"), { recursive: true });
    mkdirSync(join(root, "home", "agent"), { recursive: true });
    writeFileSync(join(root, "home", "agent", "AGENTS.md"), "hi\n");

    const out = outputsFromUnpackedImage(root);
    expect(out.root).toBe(root);
    expect(out.materialize).toBe(join(root, "home", "agent"));
    expect(readFileSync(join(out.materialize, "AGENTS.md"), "utf8")).toBe("hi\n");
    rmSync(root, { recursive: true, force: true });
  });

  test("uses the unpacked tree as materialize when it is not a session root", () => {
    const tree = join(tmpdir(), `kit-img-mat-${process.pid}`);
    rmSync(tree, { recursive: true, force: true });
    mkdirSync(tree, { recursive: true });
    writeFileSync(join(tree, "mcp.json"), "{}\n");
    expect(outputsFromUnpackedImage(tree)).toEqual({
      root: tree,
      materialize: tree,
    });
    rmSync(tree, { recursive: true, force: true });
  });
});

describe("resolveImageOutputs", () => {
  test("realizes the card storePath from the binary cache", async () => {
    const destStore = join(tmpdir(), `kit-img-store-${process.pid}`);
    const dataDir = join(tmpdir(), `kit-img-data-${process.pid}`);
    const prevData = process.env.RIG_DATA_DIR;
    process.env.RIG_DATA_DIR = dataDir;
    const realized = join(destStore, "nix", "store", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo-root");
    rmSync(destStore, { recursive: true, force: true });
    rmSync(dataDir, { recursive: true, force: true });

    const copies: string[] = [];
    const pull = async (): Promise<PullResult> => ({
      image: "https://repo.example/agents/demo@latest",
      card: {
        storePath: "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo-root",
        cacheUrl: "https://repo.example/cache",
        name: "demo",
      } as PullResult["card"],
      storePath: "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo-root",
      cacheUrl: "https://repo.example/cache",
      fetched: [],
      reused: [],
    });

    try {
      const out = await resolveImageOutputs("repo.example/agents/demo:latest", {
        storeRoot: destStore,
        pull,
        copyFromCache: async (_cache, dest, storePath) => {
          const paths = Array.isArray(storePath) ? storePath : [storePath];
          copies.push(...paths.map((path) => `${dest}:${path}`));
          mkdirSync(join(realized, "home", "agent"), { recursive: true });
          mkdirSync(join(realized, "bin"), { recursive: true });
          writeFileSync(join(realized, "home", "agent", "AGENTS.md"), "pulled\n");
          return realized;
        },
      });
      expect(copies).toEqual([
        `${destStore}:/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo-root`,
      ]);
      expect(out.root).toBe(realized);
      expect(readFileSync(join(out.materialize, "AGENTS.md"), "utf8")).toBe("pulled\n");
    } finally {
      rmSync(destStore, { recursive: true, force: true });
      rmSync(dataDir, { recursive: true, force: true });
      if (prevData === undefined) delete process.env.RIG_DATA_DIR;
      else process.env.RIG_DATA_DIR = prevData;
    }
  });
});
