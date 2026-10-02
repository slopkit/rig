import { describe, expect, test } from "bun:test";
import type { S3Client } from "bun";
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { emptyCatalog } from "../../src/lib/card.ts";
import { archiveLayerFlake, lockHashFromNixJson, publishLayerImage, removePublishStaging, resolveLayerSource, samePublishedStore, agentPublishPullUnits } from "../../src/lib/publish.ts";
import { flakeInstallable } from "../../src/lib/nix-system.ts";
import type { NixLayer } from "../../src/lib/nix-eval.ts";

function nixLayer(partial: Partial<NixLayer> & Pick<NixLayer, "name">): NixLayer {
  return {
    description: "",
    image: null,
    depends: [],
    enable: true,
    packages: [],
    scripts: {},
    skills: [],
    models: { default: null, providers: {} },
    mcp: {},
    secrets: {},
    privileged: [],
    sandbox: { networkAllow: [], networkDeny: [], fsWriteAllow: [], fsWriteDeny: [] },
    files: [],
    hooks: [],
    dir: `/workspace/layers/${partial.name}`,
    ...partial,
  };
}

function stubArchive() {
  return {
    bytes: new Uint8Array([1]),
    narHash: "sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
    fileName: "flake.tar.gz",
  };
}

function fakeS3(writes?: string[]): S3Client {
  return {
    write: async (key: string) => {
      writes?.push(String(key));
    },
    file: () => ({
      exists: async () => false,
      text: async () => "",
    }),
  } as unknown as S3Client;
}

describe("lockHashFromNixJson", () => {
  const sri = "sha256-uov72Np3c8QKYOy51N9SsgdVUt6namRtYx32Pf2RWAs=";

  test("reads flake prefetch hash", () => {
    expect(lockHashFromNixJson({ hash: sri, storePath: "/nix/store/x-source" })).toBe(sri);
  });

  test("reads Lix / Nix 2.18 path-info array", () => {
    expect(lockHashFromNixJson([{ path: "/nix/store/x-source", narHash: sri }])).toBe(sri);
  });

  test("reads CppNix 2.19+ path-info map", () => {
    expect(lockHashFromNixJson({
      "/nix/store/x-source": { narHash: sri, narSize: 3240 },
    })).toBe(sri);
  });

  test("returns undefined when the lock hash is missing", () => {
    expect(lockHashFromNixJson({ path: "/nix/store/x-source", inputs: {} })).toBeUndefined();
    expect(lockHashFromNixJson([{}])).toBeUndefined();
  });
});

describe("samePublishedStore", () => {
  test("matches equal storePath and empty package-less cards", () => {
    expect(samePublishedStore(null, "/nix/store/a", "x86_64-linux")).toBe(false);
    expect(
      samePublishedStore(
        { storePath: "/nix/store/a", system: "x86_64-linux" } as never,
        "/nix/store/a",
        "x86_64-linux",
      ),
    ).toBe(true);
    expect(
      samePublishedStore(
        { storePath: "/nix/store/a", system: "x86_64-linux" } as never,
        "/nix/store/b",
        "x86_64-linux",
      ),
    ).toBe(false);
    expect(samePublishedStore({} as never, "", "x86_64-linux")).toBe(true);
    expect(
      samePublishedStore({ storePath: "/nix/store/a", system: "x86_64-linux" } as never, "", "x86_64-linux"),
    ).toBe(
      false,
    );
  });

  test("does not treat an x86 card as unchanged when publishing aarch64", () => {
    expect(
      samePublishedStore(
        { storePath: "/nix/store/a", system: "x86_64-linux" } as never,
        "/nix/store/a",
        "aarch64-linux",
      ),
    ).toBe(false);
  });
});

describe("publishLayerImage session root", () => {
  test("does not build or copy a root for a package-less layer", async () => {
    const built: string[] = [];
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(),
      repo: "https://repo.slopkit.dev",
      name: "unslop",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () => nixLayer({ name: "unslop" }),
      archiveLayer: async () => stubArchive(),
      nixBuild: async (installable) => {
        built.push(installable);
        throw new Error(`should not build ${installable}`);
      },
    });
    expect(built).toEqual([]);
    expect(published.storePath).toBe("");
    expect(published.uploaded).toBe(0);
    expect(published.card.storePath).toBeUndefined();
    expect(published.card.sizeBytes).toBe(0);
    expect(published.card.sizeMiB).toBe(0);
  });

  test("publishes a real layer archive and Nix source lock in its card", async () => {
    const writes: string[] = [];
    const workspaceRoot = `${import.meta.dir}/../../..`;
    const published = await publishLayerImage({
      root: workspaceRoot,
      client: fakeS3(writes),
      repo: "https://repo.slopkit.dev",
      name: "unslop",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
    });
    expect(published.card.description).toContain("pstack unslop");
    expect(published.card.flake?.url).toBe(
      "https://repo.slopkit.dev/layers/unslop@latest/flake.tar.gz",
    );
    expect(published.card.flake?.narHash).toMatch(/^sha256-/);
    expect(writes).toContain("layers/unslop@latest/flake.tar.gz");
  });

  test("workspace flake exposes the layer root publish builds", () => {
    const workspaceRoot = `${import.meta.dir}/../../..`;
    const result = Bun.spawnSync([
      "nix",
      "--extra-experimental-features",
      "nix-command flakes",
      "eval",
      "--raw",
      `${workspaceRoot}#layers-shell-root.name`,
    ], { stdout: "pipe", stderr: "pipe" });
    expect(result.stderr.toString()).not.toContain("does not provide attribute");
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString().trim()).toBe("kit-layer-shell-root");
  });

  test("Nix can prefetch the generated single-root archive", async () => {
    const source = `${import.meta.dir}/../../../layers/unslop`;
    const archive = await archiveLayerFlake(source, "unslop");
    const path = `/tmp/rig-layer-prefetch-${process.pid}.tar.gz`;
    writeFileSync(path, archive.bytes);
    try {
      const result = Bun.spawnSync([
        "nix", "--extra-experimental-features", "nix-command flakes",
        "flake", "prefetch", "--json", `file://${path}`,
      ], { stdout: "pipe", stderr: "pipe" });
      expect(result.exitCode).toBe(0);
      const metadata = JSON.parse(result.stdout.toString()) as { hash?: string; storePath?: string };
      expect(metadata.hash).toBe(archive.narHash);
      expect(metadata.storePath).toMatch(/^\/nix\/store\//);
    } finally {
      rmSync(path, { force: true });
    }
  });

  test("removePublishStaging deletes a read-only tree", () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-ro-stage-"));
    writeFileSync(join(dir, "x"), "x");
    chmodSync(dir, 0o555);
    removePublishStaging(dir);
    expect(existsSync(dir)).toBe(false);
  });

  test("still builds a root when the layer has packages", async () => {
    const built: string[] = [];
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(),
      repo: "https://repo.slopkit.dev",
      name: "shell",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "shell",
          packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-bash-interactive-5.3"],
        }),
      nixBuild: async (installable) => {
        built.push(installable);
        return "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-layer-shell-root";
      },
      archiveLayer: async () => stubArchive(),
      cachePullSize: async () => 12_345,
      pushStorePaths: async () => ({ uploaded: 1 }),
    });
    expect(built).toEqual(["/kit#layers-shell-root"]);
    expect(published.card.sizeBytes).toBe(12_345);
    expect(published.storePath).toBe(
      "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-layer-shell-root",
    );
    expect(published.card.storePath).toBe(published.storePath);
  });

  test("skips push and card write when remote storePath matches", async () => {
    const storePath =
      "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-layer-shell-root";
    let pushed = 0;
    const writes: string[] = [];
    const remoteCard = {
      kind: "layer" as const,
      name: "shell",
      tag: "latest",
      system: "x86_64-linux",
      storePath,
      sizeBytes: 12_345,
      flake: {
        url: "https://repo.slopkit.dev/layers/shell@latest/flake.tar.gz",
        narHash: "sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
      },
    };
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(writes),
      repo: "https://repo.slopkit.dev",
      name: "shell",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "shell",
          packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-bash-interactive-5.3"],
        }),
      nixBuild: async () => storePath,
      cachePullSize: async () => 12_345,
      pushStorePaths: async () => {
        pushed++;
        return { uploaded: 1 };
      },
      readRemoteCard: async () => remoteCard as never,
      system: "x86_64-linux",
    });
    expect(pushed).toBe(0);
    expect(writes).toEqual([]);
    expect(published.uploaded).toBe(0);
    expect(published.storePath).toBe(storePath);
  });

  test("publishes a flake archive when the layer source directory is absent", async () => {
    const writes: string[] = [];
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(writes),
      repo: "https://repo.slopkit.dev",
      name: "unslop",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "unslop",
          description: "pstack unslop — cut AI tells from writing (fetchFromGitHub pin).",
          dir: "/no/such/layers/unslop",
          skills: [
            {
              name: "unslop",
              path: null,
              repo: "backnotprop/pstack",
              skill: "unslop",
              rev: "18e0e908a13553b0e58d065ab26dbc9a972ec8ba",
              hash: "sha256-NRg2kDFSV1O6v9YgHkYx2Yv8dZDs7pdQXPuyqXaGSNo=",
            },
          ],
        }),
      nixBuild: async () => {
        throw new Error("should not build a package-less layer");
      },
    });
    expect(published.unchanged).toBe(false);
    expect(published.card.flake?.url).toBe(
      "https://repo.slopkit.dev/layers/unslop@latest/flake.tar.gz",
    );
    expect(published.card.flake?.narHash).toMatch(/^sha256-/);
    expect(writes).toContain("layers/unslop@latest/flake.tar.gz");
  });

  test("reconstructed skill-only flake keeps the pinned skill", async () => {
    const source = await resolveLayerSource("/kit", nixLayer({
      name: "unslop",
      description: "pstack unslop — cut AI tells from writing (fetchFromGitHub pin).",
      dir: "/no/such/layers/unslop",
      skills: [
        {
          name: "unslop",
          path: null,
          repo: "backnotprop/pstack",
          skill: "unslop",
          rev: "18e0e908a13553b0e58d065ab26dbc9a972ec8ba",
          hash: "sha256-NRg2kDFSV1O6v9YgHkYx2Yv8dZDs7pdQXPuyqXaGSNo=",
        },
      ],
    }));
    try {
      const result = Bun.spawnSync([
        "nix", "--extra-experimental-features", "nix-command flakes",
        "eval", "--impure", "--json", "--expr",
        `let
          lib = {
            optionalAttrs = cond: attrs: if cond then attrs else { };
            mapAttrs = f: set:
              builtins.listToAttrs (map
                (name: { inherit name; value = f name set.\${name}; })
                (builtins.attrNames set));
          };
          layer = import ${JSON.stringify(`${source.dir}/default.nix`)} { inherit lib; layers = { }; };
        in map (s: s.name) layer.skills`,
      ], { stdout: "pipe", stderr: "pipe" });
      if (result.exitCode !== 0) {
        throw new Error(result.stderr.toString() || result.stdout.toString());
      }
      expect(JSON.parse(result.stdout.toString())).toEqual(["unslop"]);
    } finally {
      if (source.ephemeral) removePublishStaging(source.dir);
    }
  });

  test("uses the workspace checkout when layer.dir is absent", async () => {
    const workspaceRoot = `${import.meta.dir}/../../..`;
    const source = `${workspaceRoot}/layers/unslop`;
    const direct = await archiveLayerFlake(source, "unslop");
    const published = await publishLayerImage({
      root: workspaceRoot,
      client: fakeS3(),
      repo: "https://repo.slopkit.dev",
      name: "unslop",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "unslop",
          description: "pstack unslop — cut AI tells from writing (fetchFromGitHub pin).",
          dir: "/no/such/layers/unslop",
        }),
    });
    expect(published.card.flake?.narHash).toBe(direct.narHash);
    expect(published.card.flake?.url).toBe(
      "https://repo.slopkit.dev/layers/unslop@latest/flake.tar.gz",
    );
  });

  test("an existing layer directory keeps its source flake lock", async () => {
    const workspaceRoot = `${import.meta.dir}/../../..`;
    const source = `${workspaceRoot}/layers/git`;
    const direct = await archiveLayerFlake(source, "git");
    const published = await publishLayerImage({
      root: workspaceRoot,
      client: fakeS3(),
      repo: "https://repo.slopkit.dev",
      name: "git",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "git",
          dir: source,
          description: "Git CLI and base VCS conventions.",
          packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-git-minimal"],
        }),
      nixBuild: async () => "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-layer-git-root",
      cachePullSize: async () => 1,
      pushStorePaths: async () => ({ uploaded: 1 }),
    });
    expect(published.card.flake?.narHash).toBe(direct.narHash);
    expect(published.card.flake?.url).toBe(
      "https://repo.slopkit.dev/layers/git@latest/flake.tar.gz",
    );
    expect(published.card.storePath).toBe(
      "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-layer-git-root",
    );
  });

  test("skips package-less layer when remote card already exists", async () => {
    const writes: string[] = [];
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(writes),
      repo: "https://repo.slopkit.dev",
      name: "unslop",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () => nixLayer({ name: "unslop" }),
      readRemoteCard: async () =>
        ({
          kind: "layer",
          name: "unslop",
          tag: "latest",
          sizeBytes: 0,
          flake: {
            url: "https://repo.slopkit.dev/layers/unslop@latest/flake.tar.gz",
            narHash: "sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
          },
        }) as never,
    });
    expect(writes).toEqual([]);
    expect(published.uploaded).toBe(0);
    expect(published.storePath).toBe("");
  });

  test("skips a new git SHA when @latest already has the same storePath", async () => {
    const storePath =
      "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-kit-layer-shell-root";
    let pushed = 0;
    const writes: string[] = [];
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(writes),
      repo: "https://repo.slopkit.dev",
      name: "shell",
      tag: "abc1234",
      tags: ["latest", "abc1234"],
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "shell",
          packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-bash-interactive-5.3"],
        }),
      nixBuild: async () => storePath,
      cachePullSize: async () => 12_345,
      pushStorePaths: async () => {
        pushed++;
        return { uploaded: 1 };
      },
      readRemoteCard: async (ref) => {
        if (ref.tag === "latest") {
          return {
            kind: "layer",
            name: "shell",
            tag: "latest",
            system: "x86_64-linux",
            storePath,
            sizeBytes: 12_345,
            flake: {
              url: "https://repo.slopkit.dev/layers/shell@latest/flake.tar.gz",
              narHash: "sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            },
          } as never;
        }
        return null;
      },
      system: "x86_64-linux",
    });
    expect(pushed).toBe(0);
    expect(writes).toEqual([]);
    expect(published.unchanged).toBe(true);
    expect(published.uploaded).toBe(0);
  });

  test("on change pushes once and writes every requested tag", async () => {
    const storePath =
      "/nix/store/cccccccccccccccccccccccccccccccc-kit-layer-shell-root";
    let pushed = 0;
    const writes: string[] = [];
    const published = await publishLayerImage({
      root: "/kit",
      client: fakeS3(writes),
      repo: "https://repo.slopkit.dev",
      name: "shell",
      tag: "latest",
      tags: ["latest", "abc1234"],
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "shell",
          packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-bash-interactive-5.3"],
        }),
      nixBuild: async () => storePath,
      cachePullSize: async () => 99,
      archiveLayer: async () => stubArchive(),
      pushStorePaths: async () => {
        pushed++;
        return { uploaded: 2 };
      },
      readRemoteCard: async (ref) => {
        if (ref.tag === "latest") {
          return {
            kind: "layer",
            name: "shell",
            tag: "latest",
            system: "x86_64-linux",
            storePath: "/nix/store/oldoldoldoldoldoldoldoldoldoldoldo-kit-layer-shell-root",
            sizeBytes: 1,
          } as never;
        }
        return null;
      },
    });
    expect(pushed).toBe(1);
    expect(published.unchanged).toBe(false);
    expect(published.uploaded).toBe(2);
    expect(writes.some((k) => k.includes("layers/shell@latest"))).toBe(true);
    expect(writes.some((k) => k.includes("layers/shell@abc1234"))).toBe(true);
  });

  test("cross-builds via pkgsCross installable, not nix --system", async () => {
    const built: string[] = [];
    await publishLayerImage({
      root: "/kit",
      client: fakeS3(),
      repo: "https://repo.slopkit.dev",
      name: "shell",
      tag: "latest",
      catalog: emptyCatalog("https://repo.slopkit.dev"),
      log: () => {},
      evalLayer: async () =>
        nixLayer({
          name: "shell",
          packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-bash-interactive-5.3"],
        }),
      nixBuild: async (installable) => {
        built.push(installable);
        return "/nix/store/dddddddddddddddddddddddddddddddd-kit-layer-shell-root";
      },
      archiveLayer: async () => stubArchive(),
      cachePullSize: async () => 1,
      pushStorePaths: async () => ({ uploaded: 1 }),
      system: "aarch64-linux",
    });
    expect(built).toEqual([flakeInstallable("/kit", "layers-shell-root", "aarch64-linux")]);
  });
});

describe("agentPublishPullUnits", () => {
  test("walks layers, then root, then home so shared NARs stay incremental", () => {
    expect(
      agentPublishPullUnits(
        [
          { name: "git", storePath: "/nix/store/git-root" },
          { name: "shell", storePath: "/nix/store/shell-root" },
        ],
        "/nix/store/agent-root",
        "/nix/store/agent-home",
      ),
    ).toEqual([
      { name: "git", storePath: "/nix/store/git-root" },
      { name: "shell", storePath: "/nix/store/shell-root" },
      { name: "root", storePath: "/nix/store/agent-root" },
      { name: "home", storePath: "/nix/store/agent-home" },
    ]);
  });
});
