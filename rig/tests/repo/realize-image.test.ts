import { describe, expect, test } from "bun:test";
import { basename } from "node:path";
import { realizePulledImage } from "../../src/lib/realize-image.ts";
import type { PullResult } from "../../src/lib/pull-image.ts";
import type { TransferState } from "../../src/lib/transfer.ts";

function storeBase(storePath: string): string {
  return basename(storePath);
}

function asPaths(storePath: string | string[]): string[] {
  return Array.isArray(storePath) ? storePath : [storePath];
}

function pulled(): PullResult {
  return {
    image: "https://cache.test/agents/demo@latest",
    card: {
      kind: "agent",
      name: "demo",
      tag: "latest",
      description: "d",
      repo: "https://cache.test",
      image: "https://cache.test/agents/demo@latest",
      avatarUrl: "",
      compose: ["git", "shell"],
      depends: [],
      layers: [
        {
          name: "git",
          tag: "latest",
          image: "",
          cardUrl: "",
          storePath: "/nix/store/git-root",
        },
        {
          name: "shell",
          tag: "latest",
          image: "",
          cardUrl: "",
          storePath: "/nix/store/shell-root",
        },
      ],
      secrets: [],
      skills: [],
      mcp: [],
      sandbox: { networkAllow: 0, writeAllow: 0 },
      storePath: "/nix/store/agent-root",
      cacheUrl: "https://cache.test/cache",
      sizeBytes: 1,
      sizeMiB: 0,
      pulls: 1,
      versions: [],
      publishedAt: new Date().toISOString(),
      pullCommand: "rig pull",
    },
    storePath: "/nix/store/agent-root",
    cacheUrl: "https://cache.test/cache",
    fetched: [],
    reused: [],
  };
}

describe("realizePulledImage", () => {
  test("copies agent root and home and does not copy layer roots", async () => {
    const result = pulled();
    result.materializeStorePath = "/nix/store/agent-home";
    const copied: string[] = [];
    await realizePulledImage(result, "/data/store", {
      copyFromCache: async (_cache, _dest, storePath) => {
        copied.push(...asPaths(storePath));
        return `/data/store/nix/store/${storeBase(asPaths(storePath)[0]!)}`;
      },
    });
    expect(copied).toEqual(["/nix/store/agent-root", "/nix/store/agent-home"]);
  });

  test("copies missing root and home in one copyFromCache call", async () => {
    const result = pulled();
    result.materializeStorePath = "/nix/store/agent-home";
    const calls: Array<string | string[]> = [];
    await realizePulledImage(result, "/data/store", {
      copyFromCache: async (_cache, _dest, storePath) => {
        calls.push(storePath);
        const first = Array.isArray(storePath) ? storePath[0]! : storePath;
        return `/data/store/nix/store/${storeBase(first)}`;
      },
    });
    expect(calls).toEqual([["/nix/store/agent-root", "/nix/store/agent-home"]]);
  });

  test("does not walk remote narinfo while copying", async () => {
    let walked = false;
    await realizePulledImage(pulled(), "/data/store", {
      walkClosure: async () => {
        walked = true;
        return [];
      },
      copyFromCache: async (_cache, _dest, storePath) => storePath,
    });
    expect(walked).toBe(false);
  });

  test("copies layer store paths when the card has no agent root", async () => {
    const calls: Array<string | string[]> = [];
    const result = pulled();
    result.storePath = undefined;
    result.card.storePath = undefined;

    await realizePulledImage(result, "/data/store", {
      copyFromCache: async (_cache, _dest, storePath) => {
        calls.push(storePath);
        return `/data/store/nix/store/${storeBase(asPaths(storePath)[0]!)}`;
      },
    });
    expect(calls).toEqual([["/nix/store/git-root", "/nix/store/shell-root"]]);
  });

  test("seeds root size from the card before copy starts", async () => {
    const result = pulled();
    result.card.layers[0]!.sizeBytes = 10 * 1024 * 1024;
    result.card.layers[1]!.sizeBytes = 12 * 1024 * 1024;
    result.card.sizeBytes = 120 * 1024 * 1024;
    const frames: TransferState[] = [];
    await realizePulledImage(result, "/data/store", {
      onTransfer: (state) => frames.push(state),
      copyFromCache: async (_cache, _dest, storePath) => storePath,
    });
    expect(frames[0]?.units.map((unit) => ({ name: unit.name, sizeBytes: unit.sizeBytes }))).toEqual([
      { name: "root", sizeBytes: 120 * 1024 * 1024 },
    ]);
  });

  test("splits card sizeBytes between root and home", async () => {
    const result = pulled();
    result.materializeStorePath = "/nix/store/agent-home";
    result.card.sizeBytes = 120 * 1024 * 1024;
    result.card.homeSizeBytes = 5 * 1024 * 1024;
    const frames: TransferState[] = [];
    await realizePulledImage(result, "/data/store", {
      onTransfer: (state) => frames.push(state),
      copyFromCache: async (_cache, _dest, storePath) => storePath,
    });
    expect(frames[0]?.units.map((unit) => ({ name: unit.name, sizeBytes: unit.sizeBytes }))).toEqual([
      { name: "root", sizeBytes: 115 * 1024 * 1024 },
      { name: "home", sizeBytes: 5 * 1024 * 1024 },
    ]);
  });

  test("forwards nix download bytes onto the pulling unit", async () => {
    const result = pulled();
    result.card.sizeBytes = 10 * 1024 * 1024;
    const frames: TransferState[] = [];
    await realizePulledImage(result, "/data/store", {
      onTransfer: (state) => frames.push(structuredClone(state)),
      copyFromCache: async (_cache, _dest, storePath, onProgress) => {
        onProgress?.({ doneBytes: 4 * 1024 * 1024, expectedBytes: 10 * 1024 * 1024 });
        return storePath;
      },
    });
    const mid = frames.find((frame) =>
      frame.units.some((unit) => unit.name === "root" && unit.doneBytes === 4 * 1024 * 1024),
    );
    expect(mid?.units.find((unit) => unit.name === "root")).toMatchObject({
      status: "pushing",
      doneBytes: 4 * 1024 * 1024,
      expectedBytes: 10 * 1024 * 1024,
    });
  });

  test("caps combined copy progress at root plus home", async () => {
    const result = pulled();
    result.materializeStorePath = "/nix/store/agent-home";
    result.card.sizeBytes = 120 * 1024 * 1024;
    result.card.homeSizeBytes = 5 * 1024 * 1024;
    const frames: TransferState[] = [];
    await realizePulledImage(result, "/data/store", {
      onTransfer: (state) => frames.push(structuredClone(state)),
      copyFromCache: async (_cache, _dest, storePath, onProgress) => {
        onProgress?.({ doneBytes: 118 * 1024 * 1024, expectedBytes: 120 * 1024 * 1024 });
        return storePath;
      },
    });
    const mid = frames.find((frame) =>
      frame.units.some((unit) => unit.name === "root" && unit.doneBytes === 118 * 1024 * 1024),
    );
    expect(mid).toBeDefined();
  });

  test("does not copy a layer or root that has no storePath", async () => {
    const copied: string[] = [];
    const result = pulled();
    result.storePath = undefined;
    result.card.storePath = undefined;
    result.card.layers = [
      { name: "unslop", tag: "latest", image: "", cardUrl: "" },
      { name: "shell", tag: "latest", image: "", cardUrl: "", storePath: "/nix/store/shell-root" },
    ];
    const out = await realizePulledImage(result, "/data/store", {
      walkClosure: async () => [],
      copyFromCache: async (_cache, _dest, storePath) => {
        copied.push(...asPaths(storePath));
        return `/data/store/nix/store/${storeBase(asPaths(storePath)[0]!)}`;
      },
    });
    expect(copied).toEqual(["/nix/store/shell-root"]);
    expect(out.root).toBe("/data/store");
  });

  test("skips copy and narinfo walk when every store path is already local", async () => {
    const copied: string[] = [];
    const frames: TransferState[] = [];
    await realizePulledImage(pulled(), "/data/store", {
      destExists: () => true,
      walkClosure: async () => {
        throw new Error("should not walk remote narinfo");
      },
      copyFromCache: async (_cache, _dest, storePath) => {
        copied.push(storePath);
        return storePath;
      },
      onTransfer: (state) => frames.push(state),
    });
    expect(copied).toEqual([]);
    expect(frames.at(-1)?.units.every((u) => u.status === "skipped")).toBe(true);
  });
});
