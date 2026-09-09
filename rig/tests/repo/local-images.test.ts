import { afterEach, describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, rmSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ArtifactCard } from "../../src/lib/card.ts";
import type { PullResult } from "../../src/lib/pull-image.ts";
import {
  findLocalAgent,
  findLocalLayer,
  listLocalAgents,
  listLocalLayers,
  openRigDb,
  recordPulledImage,
  removeLocalAgent,
  removeLocalLayer,
  rigDbPath,
  sessionUsesImage,
} from "../../src/lib/local-images.ts";

const DIR = join(tmpdir(), `rig-local-images-${process.pid}`);

function card(opts: {
  name: string;
  tag?: string;
  layers: { name: string; storePath: string }[];
  storePath: string;
  materializeStorePath?: string;
}): ArtifactCard {
  const tag = opts.tag ?? "latest";
  return {
    kind: "agent",
    name: opts.name,
    tag,
    description: opts.name,
    repo: "https://cache.test",
    image: `https://cache.test/agents/${opts.name}@${tag}`,
    avatarUrl: "avatar.png",
    stack: opts.layers.map((l) => l.name),
    depends: [],
    layers: opts.layers.map((l) => ({
      name: l.name,
      tag: "latest",
      image: `https://cache.test/layers/${l.name}@latest`,
      cardUrl: "",
      storePath: l.storePath,
    })),
    secrets: [],
    skills: [],
    mcp: [],
    sandbox: { networkAllow: 0, writeAllow: 0 },
    storePath: opts.storePath,
    materializeStorePath: opts.materializeStorePath,
    cacheUrl: "https://cache.test/cache",
    sizeBytes: 1024,
    sizeMiB: 0,
    pulls: 1,
    versions: [],
    publishedAt: new Date().toISOString(),
    pullCommand: "rig pull",
  };
}

function layerCard(opts: {
  name: string;
  tag?: string;
  storePath?: string;
}): ArtifactCard {
  const tag = opts.tag ?? "latest";
  return {
    kind: "layer",
    name: opts.name,
    tag,
    description: opts.name,
    repo: "https://cache.test",
    image: `https://cache.test/layers/${opts.name}@${tag}`,
    avatarUrl: "avatar.png",
    stack: [],
    depends: [],
    layers: [],
    secrets: [],
    skills: [],
    mcp: [],
    sandbox: { networkAllow: 0, writeAllow: 0 },
    storePath: opts.storePath,
    cacheUrl: "https://cache.test/cache",
    sizeBytes: 512,
    sizeMiB: 0,
    pulls: 1,
    versions: [],
    publishedAt: new Date().toISOString(),
    pullCommand: "rig pull",
  };
}

function pulled(c: ArtifactCard): PullResult {
  return {
    image: c.image,
    card: c,
    storePath: c.storePath,
    cacheUrl: c.cacheUrl ?? "https://cache.test/cache",
    materializeStorePath: c.materializeStorePath,
    fetched: [],
    reused: [],
  };
}

function touchStore(dest: string, storePath: string): string {
  const realized = join(dest, "nix", "store", storePath.split("/").pop()!);
  mkdirSync(realized, { recursive: true });
  writeFileSync(join(realized, ".keep"), "1");
  return realized;
}

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

describe("rigdb path", () => {
  test("is $RIG_DATA_DIR/rigdb.sqlite", () => {
    expect(rigDbPath("/tmp/rig-data")).toBe("/tmp/rig-data/rigdb.sqlite");
  });
});

describe("record + list", () => {
  test("lists recorded agents after pull", () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(
        card({
          name: "deepwriter",
          layers: [{ name: "base", storePath: "/nix/store/bbbb-base" }],
          storePath: "/nix/store/aaaa-deepwriter-root",
        }),
      ),
    );
    expect(listLocalAgents(db).map((a) => a.image)).toEqual([
      "https://cache.test/agents/deepwriter@latest",
    ]);
    db.close();
  });

  test("upserts the same image on a second pull", () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    const first = card({
      name: "deepwriter",
      layers: [{ name: "base", storePath: "/nix/store/bbbb-base" }],
      storePath: "/nix/store/aaaa-deepwriter-root",
    });
    recordPulledImage(db, pulled(first));
    recordPulledImage(
      db,
      pulled({
        ...first,
        storePath: "/nix/store/cccc-deepwriter-root",
        layers: [{ name: "base", storePath: "/nix/store/dddd-base", tag: "latest", image: "", cardUrl: "" }],
      }),
    );
    const listed = listLocalAgents(db);
    expect(listed).toHaveLength(1);
    expect(listed[0]!.storePath).toBe("/nix/store/cccc-deepwriter-root");
    db.close();
  });
});

describe("findLocalAgent", () => {
  test("bare name is unique or lists tags", () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(
        card({
          name: "deepwriter",
          tag: "latest",
          layers: [],
          storePath: "/nix/store/aaaa-root",
        }),
      ),
    );
    recordPulledImage(
      db,
      pulled(
        card({
          name: "deepwriter",
          tag: "abc123",
          layers: [],
          storePath: "/nix/store/bbbb-root",
        }),
      ),
    );
    expect(findLocalAgent(db, "deepwriter").tag).toBe("latest");
    expect(findLocalAgent(db, "deepwriter@abc123").tag).toBe("abc123");
    db.close();
  });
});

describe("sessionUsesImage", () => {
  const image = {
    name: "deepwriter",
    tag: "latest",
    image: "https://cache.test/agents/deepwriter@latest",
  };

  test("matches catalog name, name@tag, and image URL", () => {
    expect(sessionUsesImage({ agent: "deepwriter" }, image)).toBe(true);
    expect(sessionUsesImage({ agent: "deepwriter@latest" }, image)).toBe(true);
    expect(
      sessionUsesImage({ agent: "https://cache.test/agents/deepwriter@latest" }, image),
    ).toBe(true);
    expect(sessionUsesImage({ agent: "other" }, image)).toBe(false);
  });
});

describe("removeLocalAgent", () => {
  const base = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-base";
  const alphaRoot = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-alpha-root";
  const betaRoot = "/nix/store/cccccccccccccccccccccccccccccccc-beta-root";

  test("refuses when the supervisor is unreachable", async () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(card({ name: "alpha", layers: [], storePath: alphaRoot })),
    );
    await expect(
      removeLocalAgent(db, "alpha", {
        destStore: join(DIR, "store"),
        listSessions: async () => {
          throw new Error("connection refused");
        },
      }),
    ).rejects.toThrow(/unreachable|--force/);
    expect(listLocalAgents(db)).toHaveLength(1);
    db.close();
  });

  test("refuses when a session still uses the agent", async () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(card({ name: "alpha", layers: [], storePath: alphaRoot })),
    );
    await expect(
      removeLocalAgent(db, "alpha", {
        destStore: join(DIR, "store"),
        listSessions: async () => [{ id: "s1", name: "alpha", agent: "alpha" }],
      }),
    ).rejects.toThrow(/session/);
    expect(listLocalAgents(db)).toHaveLength(1);
    db.close();
  });

  test("--force skips the session check and drops unused units", async () => {
    const dest = join(DIR, "store");
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    const alpha = card({
      name: "alpha",
      layers: [{ name: "base", storePath: base }],
      storePath: alphaRoot,
    });
    const beta = card({
      name: "beta",
      layers: [{ name: "base", storePath: base }],
      storePath: betaRoot,
    });
    recordPulledImage(db, pulled(alpha));
    recordPulledImage(db, pulled(beta));
    const droppedBase = touchStore(dest, base);
    const droppedAlpha = touchStore(dest, alphaRoot);
    const keptBeta = touchStore(dest, betaRoot);

    const result = await removeLocalAgent(db, "alpha", {
      destStore: dest,
      force: true,
      listSessions: async () => {
        throw new Error("should not be called");
      },
    });
    expect(result.dropped).toEqual(["root"]);
    expect(result.kept).toEqual(["base"]);
    expect(existsSync(droppedAlpha)).toBe(false);
    expect(existsSync(droppedBase)).toBe(true);
    expect(existsSync(keptBeta)).toBe(true);
    expect(listLocalAgents(db).map((a) => a.name)).toEqual(["beta"]);
    db.close();
  });

  test("--force deletes a 0555 dest-store path", async () => {
    const dest = join(DIR, "store");
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(card({ name: "alpha", layers: [], storePath: alphaRoot })),
    );
    const realized = touchStore(dest, alphaRoot);
    chmodSync(realized, 0o555);
    const result = await removeLocalAgent(db, "alpha", { destStore: dest, force: true });
    expect(result.dropped).toEqual(["root"]);
    expect(existsSync(realized)).toBe(false);
    db.close();
  });
});

describe("listLocalLayers", () => {
  test("lists an explicitly pulled layer and layers used by agents", () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(
        card({
          name: "alpha",
          layers: [{ name: "base", storePath: "/nix/store/bbbb-base" }],
          storePath: "/nix/store/aaaa-alpha-root",
        }),
      ),
    );
    recordPulledImage(
      db,
      pulled(layerCard({ name: "unslop" })),
    );
    const listed = listLocalLayers(db);
    expect(listed.map((l) => l.name).sort()).toEqual(["base", "unslop"]);
    expect(listed.find((l) => l.name === "base")!.usedBy).toEqual(["alpha"]);
    expect(listed.find((l) => l.name === "unslop")!.usedBy).toEqual([]);
    db.close();
  });

  test("package-less stack layers still show used by the agent", () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(
        card({
          name: "agency-developer",
          layers: [
            { name: "base", storePath: "/nix/store/bbbb-base" },
            { name: "unslop", storePath: "" },
          ],
          storePath: "/nix/store/aaaa-alpha-root",
        }),
      ),
    );
    const listed = listLocalLayers(db);
    expect(listed.find((l) => l.name === "unslop")!.usedBy).toEqual(["agency-developer"]);
    db.close();
  });
});

describe("findLocalLayer", () => {
  test("bare name is unique or lists tags", () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(db, pulled(layerCard({ name: "unslop", tag: "latest" })));
    recordPulledImage(db, pulled(layerCard({ name: "unslop", tag: "abc123" })));
    expect(() => findLocalLayer(db, "unslop")).toThrow(/ambiguous/);
    expect(findLocalLayer(db, "unslop@abc123").tag).toBe("abc123");
    db.close();
  });
});

describe("removeLocalLayer", () => {
  const base = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-base";
  const layerRoot = "/nix/store/dddddddddddddddddddddddddddddddd-git";
  const alphaRoot = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-alpha-root";

  test("refuses when an agent still uses the layer", async () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(
      db,
      pulled(
        card({
          name: "alpha",
          layers: [{ name: "base", storePath: base }],
          storePath: alphaRoot,
        }),
      ),
    );
    await expect(
      removeLocalLayer(db, "base", {
        destStore: join(DIR, "store"),
        force: true,
        listSessions: async () => [],
      }),
    ).rejects.toThrow(/used by agent/);
    expect(listLocalLayers(db).map((l) => l.name)).toContain("base");
    db.close();
  });

  test("refuses when a session still uses the layer name", async () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(db, pulled(layerCard({ name: "git", storePath: layerRoot })));
    await expect(
      removeLocalLayer(db, "git", {
        destStore: join(DIR, "store"),
        listSessions: async () => [{ id: "s1", name: "git", agent: "git" }],
      }),
    ).rejects.toThrow(/session/);
    db.close();
  });

  test("drops an unused pulled layer", async () => {
    const dest = join(DIR, "store");
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(db, pulled(layerCard({ name: "git", storePath: layerRoot })));
    const realized = touchStore(dest, layerRoot);
    const result = await removeLocalLayer(db, "git", {
      destStore: dest,
      listSessions: async () => [],
    });
    expect(result.dropped).toEqual(["git"]);
    expect(existsSync(realized)).toBe(false);
    expect(listLocalLayers(db)).toEqual([]);
    db.close();
  });

  test("refuses when the supervisor is unreachable", async () => {
    mkdirSync(DIR, { recursive: true });
    const db = openRigDb(DIR);
    recordPulledImage(db, pulled(layerCard({ name: "git", storePath: layerRoot })));
    await expect(
      removeLocalLayer(db, "git", {
        destStore: join(DIR, "store"),
        listSessions: async () => {
          throw new Error("connection refused");
        },
      }),
    ).rejects.toThrow(/unreachable|--force/);
    db.close();
  });
});
