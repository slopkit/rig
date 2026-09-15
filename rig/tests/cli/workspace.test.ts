import { afterEach, describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { commandHelp } from "../../src/lib/help.ts";
import {
  DEFAULT_WORKSPACE_DIR,
  DEFAULT_WORKSPACE_URL,
  initWorkspace,
} from "../../src/lib/workspace.ts";

const CLI = join(import.meta.dir, "../../src/index.ts");
const DIR = join(tmpdir(), `rig-workspace-${process.pid}`);

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

function scratch(): string {
  mkdirSync(DIR, { recursive: true });
  return mkdtempSync(join(DIR, "t-"));
}

function git(cwd: string, ...args: string[]) {
  const result = Bun.spawnSync(["git", ...args], {
    cwd,
    stdout: "pipe",
    stderr: "pipe",
  });
  if ((result.exitCode ?? 1) !== 0) {
    throw new Error(
      `git ${args.join(" ")} failed: ${result.stderr.toString() || result.stdout.toString()}`,
    );
  }
}

function makeSourceRepo(): string {
  const src = join(scratch(), "src");
  mkdirSync(join(src, "layers"), { recursive: true });
  mkdirSync(join(src, "agents"), { recursive: true });
  writeFileSync(join(src, "README.md"), "kit workspace\n");
  git(src, "init", "-b", "main");
  git(src, "add", ".");
  git(src, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-m", "init");
  return src;
}

function runRig(cwd: string, ...argv: string[]) {
  return Bun.spawnSync(["bun", "run", CLI, ...argv], {
    cwd,
    stdout: "pipe",
    stderr: "pipe",
  });
}

describe("initWorkspace", () => {
  test("clones the default URL into rig-workspace", async () => {
    const cwd = scratch();
    let argv: string[] | undefined;
    const result = await initWorkspace({
      cwd,
      git: async (a) => {
        argv = a;
        return { exitCode: 0, stdout: "", stderr: "" };
      },
    });
    expect(argv).toEqual([
      "clone",
      "-q",
      "--",
      DEFAULT_WORKSPACE_URL,
      join(cwd, DEFAULT_WORKSPACE_DIR),
    ]);
    expect(result).toEqual({
      dest: join(cwd, DEFAULT_WORKSPACE_DIR),
      url: DEFAULT_WORKSPACE_URL,
    });
  });

  test("clones --url into the given directory", async () => {
    const cwd = scratch();
    const url = "https://example.test/kit.git";
    let argv: string[] | undefined;
    const result = await initWorkspace({
      cwd,
      dest: "notes",
      url,
      git: async (a) => {
        argv = a;
        return { exitCode: 0, stdout: "", stderr: "" };
      },
    });
    expect(argv).toEqual(["clone", "-q", "--", url, join(cwd, "notes")]);
    expect(result.dest).toBe(join(cwd, "notes"));
  });

  test("refuses a destination that exists and is not empty", async () => {
    const cwd = scratch();
    const dest = join(cwd, "notes");
    mkdirSync(dest, { recursive: true });
    writeFileSync(join(dest, "keep"), "1");
    await expect(
      initWorkspace({
        cwd,
        dest: "notes",
        git: async () => {
          throw new Error("git should not run");
        },
      }),
    ).rejects.toThrow("destination 'notes' exists and is not empty");
  });

  test("refuses a destination that is a file", async () => {
    const cwd = scratch();
    writeFileSync(join(cwd, "notes"), "1");
    await expect(
      initWorkspace({
        cwd,
        dest: "notes",
        git: async () => {
          throw new Error("git should not run");
        },
      }),
    ).rejects.toThrow("destination 'notes' exists and is not empty");
  });

  test("refuses a destination that starts with '-'", async () => {
    await expect(
      initWorkspace({
        cwd: scratch(),
        dest: "-oops",
        git: async () => {
          throw new Error("git should not run");
        },
      }),
    ).rejects.toThrow("destination must not start with '-'");
  });
});

describe("rig workspace init", () => {
  test("help describes cloning the starter workspace", () => {
    expect(commandHelp("workspace")).toContain("rig workspace init");
    expect(commandHelp("workspace")).toContain(DEFAULT_WORKSPACE_URL);
    const result = runRig(scratch(), "workspace", "--help");
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString()).toContain("rig workspace init");
  });

  test("clones --url into the given directory", () => {
    const src = makeSourceRepo();
    const cwd = scratch();
    const result = runRig(cwd, "workspace", "init", "notes", "--url", src);
    expect(result.stderr.toString()).toBe("");
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString()).toBe(
      `cloned ${src} → notes\n`,
    );
    expect(readFileSync(join(cwd, "notes", "README.md"), "utf8")).toBe(
      "kit workspace\n",
    );
    expect(existsSync(join(cwd, "notes", ".git"))).toBe(true);
  });

  test("default directory is rig-workspace", () => {
    const src = makeSourceRepo();
    const cwd = scratch();
    const result = runRig(cwd, "workspace", "init", "--url", src);
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString()).toBe(
      `cloned ${src} → ${DEFAULT_WORKSPACE_DIR}\n`,
    );
  });

  test("does not need a kit workspace", () => {
    const src = makeSourceRepo();
    const cwd = scratch();
    const result = runRig(cwd, "workspace", "init", "notes", "--url", src);
    expect(result.exitCode).toBe(0);
    expect(result.stderr.toString()).not.toContain("needs a kit workspace");
  });

  test("unknown subcommand exits 1", () => {
    const result = runRig(scratch(), "workspace", "clone");
    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain("unknown workspace command");
  });
});
