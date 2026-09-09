import { describe, expect, test } from "bun:test";
import { commandHelp, isHelpFlag, isVersionFlag } from "../../src/lib/help.ts";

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
});
