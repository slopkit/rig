import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { bwrapEnterArgs } from "../src/bwrap.ts";

describe("bwrapEnterArgs", () => {
  test("builds argv with session root binds and command", () => {
    const previousKitBwrap = process.env.KIT_BWRAP;
    process.env.KIT_BWRAP = "/custom/bin/bwrap";

    const argv = bwrapEnterArgs({
      rootStorePath: "/nix/store/abc-root",
      homeDir: "/data/sessions/s1/home",
      workdirHostPath: "/host/project",
      command: ["/bin/bash", "-i"],
    });

    try {
      expect(argv).toEqual([
        "/custom/bin/bwrap",
        "--ro-bind",
        "/nix/store/abc-root",
        "/",
        "--dir",
        "/home",
        "--dir",
        "/home/agent",
        "--dir",
        "/tmp",
        "--dir",
        "/dev",
        "--dir",
        "/proc",
        "--dir",
        "/nix",
        "--dir",
        "/nix/store",
        "--ro-bind",
        "/nix/store",
        "/nix/store",
        "--bind",
        "/data/sessions/s1/home",
        "/home/agent",
        "--dir",
        "/home/agent/workdir",
        "--bind",
        "/host/project",
        "/home/agent/workdir",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--chdir",
        "/home/agent/workdir",
        "--setenv",
        "HOME",
        "/home/agent",
        "--setenv",
        "PATH",
        "/bin:/usr/bin",
        "/bin/bash",
        "-i",
      ]);
    } finally {
      if (previousKitBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousKitBwrap;
    }
  });

  test("integration: enters a generated root with home content and script", () => {
    const bwrap = process.env.KIT_BWRAP || Bun.which("bwrap");
    const root = process.env.KIT_BWRAP_TEST_ROOT;
    if (!bwrap || !root) return;

    const home = mkdtempSync(join(tmpdir(), "kit-bwrap-home-"));
    const workdir = mkdtempSync(join(tmpdir(), "kit-bwrap-wd-"));
    writeFileSync(join(home, "stack.json"), "{}\n");

    const argv = bwrapEnterArgs({
      rootStorePath: root,
      homeDir: home,
      workdirHostPath: workdir,
      command: [
        "/bin/bash",
        "-c",
        'echo "$HOME"; pwd; command -v script; test -f "$HOME/stack.json"',
      ],
    });

    const result = spawnSync(argv[0], argv.slice(1), { encoding: "utf8" });
    expect(result.status).toBe(0);
    const lines = result.stdout.trim().split("\n");
    expect(lines[0]).toBe("/home/agent");
    expect(lines[1]).toBe("/home/agent/workdir");
    expect(lines[2]).toBe("/bin/script");
  });
});
