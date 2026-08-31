import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { bwrapEnterArgs } from "../src/bwrap.ts";

describe("bwrapEnterArgs", () => {
  test("builds argv with session root binds and command", () => {
    const argv = bwrapEnterArgs({
      rootStorePath: "/nix/store/abc-root",
      homeDir: "/data/sessions/s1/home",
      workdirHostPath: "/host/project",
      command: ["/bin/bash", "-i"],
    });

    expect(argv[0]).toBe("bwrap");
    expect(argv).toEqual([
      "bwrap",
      "--ro-bind",
      "/nix/store/abc-root",
      "/",
      "--bind",
      "/data/sessions/s1/home",
      "/home/agent",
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
  });

  test("integration: HOME and pwd inside bwrap when available", () => {
    const bwrap = Bun.which("bwrap");
    if (!bwrap) return;

    const root = Bun.which("bash")?.replace(/\/bin\/bash$/, "") ?? "/";
    const home = mkdtempSync(join(tmpdir(), "kit-bwrap-home-"));
    const workdir = mkdtempSync(join(tmpdir(), "kit-bwrap-wd-"));

    const argv = bwrapEnterArgs({
      rootStorePath: root,
      homeDir: home,
      workdirHostPath: workdir,
      command: ["/bin/bash", "-c", "echo $HOME; pwd"],
    });

    const result = spawnSync(argv[0], argv.slice(1), { encoding: "utf8" });
    expect(result.status).toBe(0);
    const lines = result.stdout.trim().split("\n");
    expect(lines[0]).toBe("/home/agent");
    expect(lines[1]).toBe("/home/agent/workdir");
  });
});
