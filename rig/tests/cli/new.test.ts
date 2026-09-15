import { afterEach, describe, expect, test } from "bun:test";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const CLI = join(import.meta.dir, "../../src/index.ts");
const DIR = join(tmpdir(), `rig-new-${process.pid}`);

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

function scratch(): string {
  mkdirSync(DIR, { recursive: true });
  return mkdtempSync(join(DIR, "t-"));
}

function runRig(cwd: string, ...argv: string[]) {
  return Bun.spawnSync(["bun", "run", CLI, ...argv], {
    cwd,
    stdout: "pipe",
    stderr: "pipe",
  });
}

describe("rig new workspace", () => {
  test("writes only the minimal empty workspace flake", () => {
    const cwd = scratch();
    const result = runRig(cwd, "new", "workspace", "notes");

    expect(result.exitCode).toBe(0);
    expect(readdirSync(join(cwd, "notes")).sort()).toEqual(["flake.nix"]);
    expect(readFileSync(join(cwd, "notes", "flake.nix"), "utf8")).toContain(
      'inputs.rig.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main";',
    );
    expect(readFileSync(join(cwd, "notes", "flake.nix"), "utf8")).toContain(
      "outputs = args: args.rig.lib.workspace args;",
    );
    expect(existsSync(join(cwd, "notes", "layers"))).toBe(false);
    expect(existsSync(join(cwd, "notes", "agents"))).toBe(false);
  });

  test("refuses a non-empty destination", () => {
    const cwd = scratch();
    mkdirSync(join(cwd, "notes"));
    writeFileSync(join(cwd, "notes", "keep"), "1");

    const result = runRig(cwd, "new", "workspace", "notes");

    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain("exists and is not empty");
  });

  test("rejects extra positionals and destinations outside the start directory", () => {
    const cwd = scratch();
    const extra = runRig(cwd, "new", "workspace", "notes", "extra");
    expect(extra.exitCode).toBe(1);
    expect(extra.stderr.toString()).toContain("too many positional arguments");

    const outside = runRig(cwd, "new", "workspace", "../outside");
    expect(outside.exitCode).toBe(1);
    expect(outside.stderr.toString()).toContain("destination must stay within");
    expect(existsSync(resolve(cwd, "../outside"))).toBe(false);
  });
});

describe("rig new layer and agent", () => {
  test("scaffolds explicit layer and agent modules in a workspace", () => {
    const cwd = scratch();
    expect(runRig(cwd, "new", "workspace", ".").exitCode).toBe(0);

    const layer = runRig(cwd, "new", "layer", "notes");
    expect(layer.exitCode).toBe(0);
    expect(readFileSync(join(cwd, "layers", "notes", "default.nix"), "utf8")).toContain(
      "{ pkgs, ... }:",
    );

    const agent = runRig(cwd, "new", "agent", "writer");
    expect(agent.exitCode).toBe(0);
    expect(readFileSync(join(cwd, "agents", "writer", "default.nix"), "utf8")).toContain(
      'name = "writer";',
    );
    expect(readFileSync(join(cwd, "agents", "writer", "default.nix"), "utf8")).toContain(
      "compose = [ layers.notes ];",
    );
  });

  test("auto-initializes an empty directory before scaffolding", () => {
    const cwd = scratch();
    const result = runRig(cwd, "new", "layer", "notes");

    expect(result.exitCode).toBe(0);
    expect(existsSync(join(cwd, "flake.nix"))).toBe(true);
    expect(existsSync(join(cwd, "layers", "notes", "default.nix"))).toBe(true);
  });

  test("resolves the ancestor workspace from a subdirectory", () => {
    const cwd = scratch();
    expect(runRig(cwd, "new", "workspace", ".").exitCode).toBe(0);
    const nested = join(cwd, "docs", "examples");
    mkdirSync(nested, { recursive: true });

    const result = runRig(nested, "new", "layer", "notes");

    expect(result.exitCode).toBe(0);
    expect(existsSync(join(cwd, "layers", "notes", "default.nix"))).toBe(true);
    expect(existsSync(join(nested, "flake.nix"))).toBe(false);
  });

  test("refuses duplicate artifacts and unsafe names", () => {
    const cwd = scratch();
    expect(runRig(cwd, "new", "layer", "notes").exitCode).toBe(0);

    const duplicate = runRig(cwd, "new", "layer", "notes");
    expect(duplicate.exitCode).toBe(1);
    expect(duplicate.stderr.toString()).toContain("already exists");

    const unsafe = runRig(cwd, "new", "agent", "../escape");
    expect(unsafe.exitCode).toBe(1);
    expect(unsafe.stderr.toString()).toContain("unsafe name");
    expect(existsSync(join(cwd, "escape"))).toBe(false);
  });

  test("fresh generated workspace evaluates and builds its friendly agent shape", () => {
    const cwd = scratch();
    expect(runRig(cwd, "new", "workspace", ".").exitCode).toBe(0);
    expect(runRig(cwd, "new", "layer", "notes").exitCode).toBe(0);
    expect(runRig(cwd, "new", "agent", "writer").exitCode).toBe(0);
    const flakePath = join(cwd, "flake.nix");
    writeFileSync(
      flakePath,
      readFileSync(flakePath, "utf8").replace(
        "git+https://gitlab.techtailors.net/slopkit/rig?ref=main",
        `path:${join(import.meta.dir, "../../..")}`,
      ),
    );

    const evaluated = Bun.spawnSync([
      "nix",
      "--extra-experimental-features",
      "nix-command flakes",
      "eval",
      "--json",
      ".#rig.catalog.agents.writer",
    ], { cwd, stdout: "pipe", stderr: "pipe" });
    expect(evaluated.exitCode, evaluated.stderr.toString()).toBe(0);
    expect(JSON.parse(evaluated.stdout.toString()).compose).toEqual(["base", "notes"]);

    const built = Bun.spawnSync([
      "nix",
      "--extra-experimental-features",
      "nix-command flakes",
      "build",
      ".#agents-writer",
      "--no-link",
    ], { cwd, stdout: "pipe", stderr: "pipe" });
    expect(built.exitCode, built.stderr.toString()).toBe(0);
  }, 30_000);
});
