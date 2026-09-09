import { describe, expect, test } from "bun:test";
import { realizePulledImage } from "../../src/lib/realize-image.ts";
import type { PullResult } from "../../src/lib/pull-image.ts";
import type { TransferState } from "../../src/lib/transfer.ts";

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
      stack: ["git", "shell"],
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
  test("starts layer copies before a slow closure walk finishes", async () => {
    let walked = false;
    let copying = false;
    await realizePulledImage(pulled(), "/data/store", {
      walkClosure: async () => {
        await Bun.sleep(40);
        walked = true;
        return [];
      },
      copyFromCache: async (_cache, _dest, storePath) => {
        if (!copying) {
          expect(walked).toBe(false);
          copying = true;
        }
        return storePath;
      },
    });
    expect(copying).toBe(true);
  });

  test("copies layer store paths in parallel before the agent root", async () => {
    const inflight: string[] = [];
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const frames: TransferState[] = [];

    const running = realizePulledImage(pulled(), "/data/store", {
      walkClosure: async () => [],
      onTransfer: (state) => frames.push(state),
      copyFromCache: async (_cache, _dest, storePath) => {
        inflight.push(storePath);
        await gate;
        return `/data/store/nix/store/${storePath.split("/").pop()}`;
      },
    });

    for (let i = 0; i < 40 && inflight.length < 2; i++) await Bun.sleep(1);
    expect(inflight.sort()).toEqual(["/nix/store/git-root", "/nix/store/shell-root"]);
    expect(inflight).not.toContain("/nix/store/agent-root");
    const mid = frames.at(-1);
    expect(mid?.units.filter((u) => u.status === "pushing").map((u) => u.name).sort()).toEqual([
      "git",
      "shell",
    ]);
    release();
    const out = await running;
    expect(out.root).toBe("/data/store/nix/store/agent-root");
    expect(frames.at(-1)?.units.every((u) => u.status === "done" || u.name === "home")).toBe(true);
  });

  test("seeds layer and root sizes from the card before copy starts", async () => {
    const result = pulled();
    result.card.layers[0]!.sizeBytes = 10 * 1024 * 1024;
    result.card.layers[1]!.sizeBytes = 12 * 1024 * 1024;
    result.card.sizeBytes = 120 * 1024 * 1024;
    const frames: TransferState[] = [];
    await realizePulledImage(result, "/data/store", {
      walkClosure: async () => [],
      onTransfer: (state) => frames.push(state),
      copyFromCache: async (_cache, _dest, storePath) => storePath,
    });
    expect(frames[0]?.units.map((unit) => ({ name: unit.name, sizeBytes: unit.sizeBytes }))).toEqual([
      { name: "git", sizeBytes: 10 * 1024 * 1024 },
      { name: "shell", sizeBytes: 12 * 1024 * 1024 },
      { name: "root", sizeBytes: 120 * 1024 * 1024 },
    ]);
  });

  test("seeds remaining compressed sizes and drops dest-store hits", async () => {
    const result = pulled();
    result.card.layers[0]!.sizeBytes = 999;
    result.card.layers[1]!.sizeBytes = 999;
    result.card.sizeBytes = 999;
    const frames: TransferState[] = [];
    await realizePulledImage(result, "/data/store", {
      onTransfer: (state) => frames.push(state),
      copyFromCache: async (_cache, _dest, storePath) => storePath,
      walkClosure: async (_url, storePath) => {
        const glibc = {
          hash: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          fileSize: 400,
          references: [],
          storePath: "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-glibc",
        };
        if (storePath.includes("git")) {
          return [
            glibc,
            {
              hash: "gggggggggggggggggggggggggggggggg",
              fileSize: 100,
              references: [],
              storePath: "/nix/store/gggggggggggggggggggggggggggggggg-git-root",
            },
          ];
        }
        if (storePath.includes("shell")) {
          return [
            glibc,
            {
              hash: "ssssssssssssssssssssssssssssssss",
              fileSize: 80,
              references: [],
              storePath: "/nix/store/ssssssssssssssssssssssssssssssss-shell-root",
            },
          ];
        }
        return [
          glibc,
          {
            hash: "rrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrr",
            fileSize: 50,
            references: [],
            storePath: "/nix/store/rrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrr-agent-root",
          },
        ];
      },
      destExists: (path) => path.includes("glibc"),
    });
    const sizeOf = (name: string) =>
      frames.find((frame) => frame.units.some((unit) => unit.name === name && unit.sizeBytes < 999))
        ?.units.find((unit) => unit.name === name)?.sizeBytes;
    expect(sizeOf("git")).toBe(100);
    expect(sizeOf("shell")).toBe(80);
    expect(sizeOf("root")).toBe(50);
  });

  test("forwards nix download bytes onto the pulling unit", async () => {
    const frames: TransferState[] = [];
    await realizePulledImage(pulled(), "/data/store", {
      walkClosure: async () => [],
      onTransfer: (state) => frames.push(structuredClone(state)),
      copyFromCache: async (_cache, _dest, storePath, onProgress) => {
        onProgress?.({ doneBytes: 4 * 1024 * 1024, expectedBytes: 10 * 1024 * 1024 });
        return storePath;
      },
    });
    const mid = frames.find((frame) =>
      frame.units.some((unit) => unit.name === "git" && unit.doneBytes === 4 * 1024 * 1024),
    );
    expect(mid?.units.find((unit) => unit.name === "git")).toMatchObject({
      status: "pushing",
      doneBytes: 4 * 1024 * 1024,
      expectedBytes: 10 * 1024 * 1024,
    });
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
        copied.push(storePath);
        return `/data/store/nix/store/${storePath.split("/").pop()}`;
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
