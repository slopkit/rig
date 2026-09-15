import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import { commandHelp, isHelpFlag, isVersionFlag } from "../../src/lib/help.ts";

const CLI = join(import.meta.dir, "../../src/index.ts");

describe("help flags", () => {
  test("recognizes --help and -h", () => {
    expect(isHelpFlag("--help")).toBe(true);
    expect(isHelpFlag("-h")).toBe(true);
    expect(isHelpFlag("help")).toBe(false);
  });

  test("recognizes --version and -V", () => {
    expect(isVersionFlag("--version")).toBe(true);
    expect(isVersionFlag("-V")).toBe(true);
    expect(isVersionFlag("version")).toBe(false);
  });

  test("has per-command help for pull, session, and runtime", () => {
    expect(commandHelp("pull")).toContain("rig pull");
    expect(commandHelp("session")).toContain("pulled agent");
    expect(commandHelp("runtime")).toContain("workspace");
  });

  test("uses current workspace commands and vocabulary", () => {
    const help = commandHelp("build");
    expect(help).toContain("rig new workspace");
    expect(help).toContain("rig add");
    expect(help).toContain("rig inspect");
    expect(help).not.toContain("kit workspace");
    expect(help).not.toContain("rig stack");
  });

  test("rig update --help describes pulling the installer", () => {
    const result = Bun.spawnSync(["bun", "run", CLI, "update", "--help"], {
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(result.exitCode).toBe(0);
    const out = result.stdout.toString();
    expect(out).toContain("rig update");
    expect(out).toContain("https://rig.slopkit.dev/install.sh");
  });

  test("rig workspace --help describes cloning the starter workspace", () => {
    expect(commandHelp("workspace")).toContain("rig workspace init");
    expect(commandHelp("new")).toContain("Create an empty workspace");
    expect(commandHelp("workspace")).toContain(
      "https://gitlab.techtailors.net/slopkit/rig-workspace.git",
    );
    const result = Bun.spawnSync(["bun", "run", CLI, "workspace", "--help"], {
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString()).toContain("rig new workspace");
  });
});
