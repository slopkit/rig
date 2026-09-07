import { describe, expect, test } from "bun:test";
import type { S3Client } from "bun";
import { emptyCatalog } from "../../src/lib/card.ts";
import { publishLayerImage, samePublishedStore } from "../../src/lib/publish.ts";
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
    secretspec: null,
    sandbox: { networkAllow: [], networkDeny: [], fsWriteAllow: [], fsWriteDeny: [] },
    files: [],
    hooks: [],
    dir: `kitLayers.${partial.name}`,
    ...partial,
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

describe("samePublishedStore", () => {
  test("matches equal storePath and empty package-less cards", () => {
    expect(samePublishedStore(null, "/nix/store/a")).toBe(false);
    expect(
      samePublishedStore(
        { storePath: "/nix/store/a" } as never,
        "/nix/store/a",
      ),
    ).toBe(true);
    expect(
      samePublishedStore({ storePath: "/nix/store/a" } as never, "/nix/store/b"),
    ).toBe(false);
    expect(samePublishedStore({} as never, "")).toBe(true);
    expect(samePublishedStore({ storePath: "/nix/store/a" } as never, "")).toBe(
      false,
    );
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
      pathClosureSize: async () => 12_345,
      pushStorePaths: async () => ({ uploaded: 1 }),
    });
    expect(built).toEqual(["/kit#layers-shell-root"]);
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
      storePath,
      sizeBytes: 12_345,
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
      pathClosureSize: async () => 12_345,
      pushStorePaths: async () => {
        pushed++;
        return { uploaded: 1 };
      },
      readRemoteCard: async () => remoteCard as never,
    });
    expect(pushed).toBe(0);
    expect(writes).toEqual([]);
    expect(published.uploaded).toBe(0);
    expect(published.storePath).toBe(storePath);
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
        }) as never,
    });
    expect(writes).toEqual([]);
    expect(published.uploaded).toBe(0);
    expect(published.storePath).toBe("");
  });
});
