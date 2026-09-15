import { afterEach, describe, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { addLayer, declareFlakeInput } from "../../src/lib/add-layer.ts";
import type { PullResult } from "../../src/lib/pull-image.ts";
import { listLocalInspectImages, openRigDb } from "../../src/lib/local-images.ts";
import { archiveLayerFlake } from "../../src/lib/publish.ts";

const dirs: string[] = [];

function workspace(): string {
  const dir = mkdtempSync(join(tmpdir(), "rig-add-layer-"));
  dirs.push(dir);
  writeFileSync(join(dir, "flake.nix"), '{ inputs.rig.url = "https://example/rig"; outputs = args: {}; }\n');
  return dir;
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("rig add", () => {
  test("performs pull realization and SQLite recording before declaring one input", async () => {
    const dir = workspace();
    const dataDir = join(dir, "data");
    mkdirSync(join(dir, "agents"));
    writeFileSync(join(dir, "agents", "notes.nix"), "unchanged\n");
    const nix = join(dir, "fake-nix");
    writeFileSync(nix, "#!/bin/sh\nexit 0\n");
    chmodSync(nix, 0o755);
    const pulled = {
      card: {
        kind: "layer",
        name: "git",
        tag: "latest",
        repo: "https://cache.test",
        flake: {
          url: "https://cache.test/layers/git@latest/flake.tar.gz",
          narHash: "sha256-locked",
        },
      },
      flakePath: "/nix/store/git-source",
      image: "https://cache.test/layers/git@latest",
      cacheUrl: "https://cache.test/cache",
      fetched: [],
      reused: [],
    } as unknown as PullResult;
    let realized: PullResult | undefined;
    await addLayer(dir, "git@latest", { registries: {}, repositories: [] }, {
      pull: async () => pulled,
      nix: async () => nix,
      dataDir,
      realize: async (result) => {
        realized = result;
      },
    });
    expect(realized).toBe(pulled);
    expect(readFileSync(join(dir, "flake.nix"), "utf8")).toContain(
      'inputs."git".url = "https://cache.test/layers/git@latest/flake.tar.gz";',
    );
    expect(readFileSync(join(dir, "agents", "notes.nix"), "utf8")).toBe("unchanged\n");
    const db = openRigDb(dataDir);
    try {
      expect(listLocalInspectImages(db)).toHaveLength(1);
      expect(listLocalInspectImages(db)[0]).toMatchObject({
        kind: "layer",
        name: "git",
        tag: "latest",
      });
    } finally {
      db.close();
    }
  });

  test("quotes hyphenated input attributes and rejects unsafe or duplicate names", () => {
    const dir = workspace();
    expect(() => declareFlakeInput(join(dir, "flake.nix"), "../bad", "https://example/layers/bad@latest/flake.tar.gz"))
      .toThrow(/unsafe/);
    declareFlakeInput(join(dir, "flake.nix"), "git-ssh", "https://example/layers/git-ssh@latest/flake.tar.gz");
    expect(readFileSync(join(dir, "flake.nix"), "utf8")).toContain(
      'inputs."git-ssh".url = "https://example/layers/git-ssh@latest/flake.tar.gz";',
    );
    expect(() => declareFlakeInput(join(dir, "flake.nix"), "git-ssh", "https://example/layers/git-ssh@latest/flake.tar.gz"))
      .toThrow(/already declared/);
  });

  test("restores flake.nix and flake.lock when locking fails", async () => {
    const dir = workspace();
    const originalFlake = readFileSync(join(dir, "flake.nix"), "utf8");
    const originalLock = '{"version":7}\n';
    writeFileSync(join(dir, "flake.lock"), originalLock);
    const nix = join(dir, "fake-nix");
    writeFileSync(nix, "#!/bin/sh\nprintf 'lock failed' >&2\nexit 1\n");
    chmodSync(nix, 0o755);
    const pulled = {
      card: {
        kind: "layer",
        name: "git",
        tag: "latest",
        flake: {
          url: "https://cache.test/layers/git@latest/flake.tar.gz",
          narHash: "sha256-locked",
        },
      },
      image: "https://cache.test/layers/git@latest",
      cacheUrl: "https://cache.test/cache",
      fetched: [],
      reused: [],
    } as unknown as PullResult;

    await expect(addLayer(dir, "git@latest", { registries: {}, repositories: [] }, {
      pull: async () => pulled,
      nix: async () => nix,
      dataDir: join(dir, "data"),
      realize: async () => {},
    })).rejects.toThrow(/lock failed/);

    expect(readFileSync(join(dir, "flake.nix"), "utf8")).toBe(originalFlake);
    expect(readFileSync(join(dir, "flake.lock"), "utf8")).toBe(originalLock);
  });

  test("restores flake.nix when Nix cannot be resolved", async () => {
    const dir = workspace();
    const originalFlake = readFileSync(join(dir, "flake.nix"), "utf8");
    const pulled = {
      card: {
        kind: "layer",
        name: "git",
        tag: "latest",
        flake: {
          url: "https://cache.test/layers/git@latest/flake.tar.gz",
          narHash: "sha256-locked",
        },
      },
      image: "https://cache.test/layers/git@latest",
      cacheUrl: "https://cache.test/cache",
      fetched: [],
      reused: [],
    } as unknown as PullResult;

    await expect(addLayer(dir, "git@latest", { registries: {}, repositories: [] }, {
      pull: async () => pulled,
      nix: async () => {
        throw new Error("nix unavailable");
      },
      dataDir: join(dir, "data"),
      realize: async () => {},
    })).rejects.toThrow("nix unavailable");

    expect(readFileSync(join(dir, "flake.nix"), "utf8")).toBe(originalFlake);
    expect(existsSync(join(dir, "flake.lock"))).toBe(false);
  });

  test("locks a real published layer archive with Nix", async () => {
    const dir = workspace();
    writeFileSync(join(dir, "flake.nix"), "{ outputs = { self, ... }: { }; }\n");
    const archive = await archiveLayerFlake(
      join(import.meta.dir, "../../../layers/unslop"),
      "unslop",
    );
    const archivePath = join(dir, "flake.tar.gz");
    writeFileSync(archivePath, archive.bytes);
    const pulled = {
      card: {
        kind: "layer",
        name: "unslop",
        tag: "latest",
        repo: "https://repo.test",
        flake: {
          url: `file://${archivePath}`,
          narHash: archive.narHash,
        },
      },
      image: "https://repo.test/layers/unslop@latest",
      cacheUrl: "https://repo.test/cache",
      flakePath: "/nix/store/unslop-source",
      fetched: [],
      reused: [],
    } as unknown as PullResult;

    await addLayer(dir, "unslop@latest", { registries: {}, repositories: [] }, {
      pull: async () => pulled,
      nix: async () => "nix",
      dataDir: join(dir, "data"),
      realize: async () => {},
    });

    expect(readFileSync(join(dir, "flake.nix"), "utf8")).toContain(
      `inputs."unslop".url = "file://${archivePath}";`,
    );
    expect(readFileSync(join(dir, "flake.lock"), "utf8")).toContain('"unslop"');
  }, 30_000);
});
