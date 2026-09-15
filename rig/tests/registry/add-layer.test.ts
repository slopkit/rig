import { describe, expect, test } from "bun:test";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { addLayer, declareFlakeInput } from "../../src/lib/add-layer.ts";
import type { PullResult } from "../../src/lib/pull-image.ts";

function workspace(): string {
  const dir = mkdtempSync(join(tmpdir(), "rig-add-layer-"));
  writeFileSync(join(dir, "flake.nix"), '{ inputs.rig.url = "https://example/rig"; outputs = args: {}; }\n');
  return dir;
}

describe("rig add", () => {
  test("declares one input and locks without touching agent files", async () => {
    const dir = workspace();
    mkdirSync(join(dir, "agents"));
    writeFileSync(join(dir, "agents", "notes.nix"), "unchanged\n");
    const nix = join(dir, "fake-nix");
    writeFileSync(nix, "#!/bin/sh\nexit 0\n");
    chmodSync(nix, 0o755);
    const pulled = {
      card: {
        name: "git",
        flake: {
          url: "https://cache.test/layers/git@latest/flake.tar.gz",
          narHash: "sha256-locked",
        },
      },
      flakePath: "/nix/store/git-source",
    } as unknown as PullResult;
    await addLayer(dir, "git@latest", { registries: {}, repositories: [] }, {
      pull: async () => pulled,
      nix: async () => nix,
    });
    expect(readFileSync(join(dir, "flake.nix"), "utf8")).toContain(
      'inputs.git.url = "https://cache.test/layers/git@latest/flake.tar.gz";',
    );
    expect(readFileSync(join(dir, "agents", "notes.nix"), "utf8")).toBe("unchanged\n");
  });

  test("rejects unsafe and duplicate input names", () => {
    const dir = workspace();
    expect(() => declareFlakeInput(join(dir, "flake.nix"), "../bad", "https://example/layers/bad@latest/flake.tar.gz"))
      .toThrow(/unsafe/);
    declareFlakeInput(join(dir, "flake.nix"), "git", "https://example/layers/git@latest/flake.tar.gz");
    expect(() => declareFlakeInput(join(dir, "flake.nix"), "git", "https://example/layers/git@latest/flake.tar.gz"))
      .toThrow(/already declared/);
  });
});
