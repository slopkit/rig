import { describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { dumpNar } from "../../rig/src/lib/nix-nar.ts";
import { narHashToFileStem, sha256Nar } from "../../rig/src/lib/nar-cache.ts";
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
  test("unpacks the pulled NAR into the image cache", async () => {
    const src = join(tmpdir(), `kit-img-src-${process.pid}`);
    const destRoot = join(tmpdir(), `kit-img-cache-${process.pid}`);
    rmSync(src, { recursive: true, force: true });
    rmSync(destRoot, { recursive: true, force: true });
    mkdirSync(join(src, "bin"), { recursive: true });
    mkdirSync(join(src, "home", "agent"), { recursive: true });
    writeFileSync(join(src, "bin", "bash"), "#!/bin/sh\n");
    writeFileSync(join(src, "home", "agent", "AGENTS.md"), "pulled\n");
    const narPath = join(tmpdir(), `kit-img-${process.pid}.nar`);
    const narBytes = await dumpNar(src);
    writeFileSync(narPath, narBytes);
    const narHash = sha256Nar(narBytes);

    const pull = async (): Promise<PullResult> => ({
      image: "https://repo.example/agents/demo@latest",
      card: { narHash, name: "demo" } as PullResult["card"],
      narPath,
      fetched: [],
      reused: [],
    });

    const out = await resolveImageOutputs("repo.example/agents/demo:latest", {
      destRoot,
      pull,
    });
    expect(readFileSync(join(out.materialize, "AGENTS.md"), "utf8")).toBe("pulled\n");
    expect(out.root).toBe(join(destRoot, narHashToFileStem(narHash)));

    rmSync(src, { recursive: true, force: true });
    rmSync(destRoot, { recursive: true, force: true });
    rmSync(narPath, { force: true });
  });
});
