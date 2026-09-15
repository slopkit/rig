import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isKitRoot, isWorkspaceRoot, requireKitRoot, resolveRootFrom } from "../../src/lib/root.ts";

const DIR = join(tmpdir(), `rig-root-${process.pid}`);

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

describe("isKitRoot", () => {
  test("the repository root exposes the workspace helper", () => {
    expect(readFileSync(join(import.meta.dir, "../../../flake.nix"), "utf8")).toContain(
      "lib = engine.lib;",
    );
  });

  test("is true for a tree with layers/ and agents/", () => {
    mkdirSync(join(DIR, "layers"), { recursive: true });
    mkdirSync(join(DIR, "agents"), { recursive: true });
    expect(isKitRoot(DIR)).toBe(true);
  });

  test("is false for an empty directory", () => {
    mkdirSync(DIR, { recursive: true });
    expect(isKitRoot(DIR)).toBe(false);
    expect(isKitRoot("/")).toBe(false);
  });

  test("recognizes an empty workspace by its flake contract", () => {
    mkdirSync(DIR, { recursive: true });
    writeFileSync(
      join(DIR, "flake.nix"),
      "outputs = args: args.rig.lib.workspace args;\n",
    );
    expect(isWorkspaceRoot(DIR)).toBe(true);
    expect(isKitRoot(DIR)).toBe(true);
  });

  test("ignores comments and strings containing the workspace contract", () => {
    mkdirSync(DIR, { recursive: true });
    writeFileSync(
      join(DIR, "flake.nix"),
      '# outputs = args: args.rig.lib.workspace args;\n' +
        '{ description = "rig.lib.workspace"; }\n',
    );
    expect(isWorkspaceRoot(DIR)).toBe(false);
  });
});

describe("requireKitRoot", () => {
  test("throws when the directory is not a workspace", () => {
    mkdirSync(DIR, { recursive: true });
    expect(() => requireKitRoot(DIR, "rig build")).toThrow(
      /needs a rig workspace.*rig new workspace/,
    );
  });
});

describe("resolveRootFrom", () => {
  test("does not treat a compiled-binary virtual path as /", () => {
    mkdirSync(DIR, { recursive: true });
    const prev = process.cwd();
    try {
      process.chdir(DIR);
      expect(resolveRootFrom("/src/lib")).toBe(DIR);
      expect(resolveRootFrom("/src/lib")).not.toBe("/");
    } finally {
      process.chdir(prev);
    }
  });

  test("walks up from a nested path to the kit root", () => {
    mkdirSync(join(DIR, "layers"), { recursive: true });
    mkdirSync(join(DIR, "agents"), { recursive: true });
    mkdirSync(join(DIR, "rig", "src", "lib"), { recursive: true });
    expect(resolveRootFrom(join(DIR, "rig", "src", "lib"))).toBe(DIR);
  });

  test("RIG_ROOT wins over the walk", () => {
    mkdirSync(DIR, { recursive: true });
    const override = join(DIR, "override");
    mkdirSync(override, { recursive: true });
    writeFileSync(join(override, "keep"), "1");
    const prev = process.env.RIG_ROOT;
    process.env.RIG_ROOT = override;
    try {
      expect(resolveRootFrom("/src/lib")).toBe(override);
    } finally {
      if (prev === undefined) delete process.env.RIG_ROOT;
      else process.env.RIG_ROOT = prev;
    }
  });
});
