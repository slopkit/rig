import { describe, expect, test } from "bun:test";
import type { S3Client } from "bun";
import { emptyCatalog } from "../../src/lib/card.ts";
import { publishLayerImage } from "../../src/lib/publish.ts";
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

function fakeS3(): S3Client {
  return {
    write: async () => {},
    file: () => ({
      exists: async () => false,
      text: async () => "",
    }),
  } as unknown as S3Client;
}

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
});
