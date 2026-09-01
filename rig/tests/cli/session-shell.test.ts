import { afterEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  enterSessionShell,
  sessionShellArgs,
} from "../../src/lib/session-shell.ts";

const previousKitBwrap = process.env.KIT_BWRAP;
const previousRigBwrap = process.env.RIG_BWRAP;
const previousTerm = process.env.TERM;
const CLI = join(import.meta.dir, "../../src/index.ts");

afterEach(() => {
  if (previousKitBwrap === undefined) delete process.env.KIT_BWRAP;
  else process.env.KIT_BWRAP = previousKitBwrap;
  if (previousRigBwrap === undefined) delete process.env.RIG_BWRAP;
  else process.env.RIG_BWRAP = previousRigBwrap;
  if (previousTerm === undefined) delete process.env.TERM;
  else process.env.TERM = previousTerm;
});

describe("session shell", () => {
  test("usage documents session shell (not a host devenv profile)", () => {
    const result = Bun.spawnSync(["bun", "run", CLI, "help"], {
      stdout: "pipe",
      stderr: "pipe",
    });

    expect(result.exitCode).toBe(0);
    const output = result.stdout.toString();
    expect(output).toContain("rig shell <name|id>");
    expect(output).toContain("rig session create");
    expect(output).toContain("rig session list");
    expect(output).not.toContain("rig sessions");
    expect(output).not.toContain("kit devenv");
    expect(output).not.toContain("rig shell [<profile>]");
  });

  test("requires a session name before starting the runtime", () => {
    const result = Bun.spawnSync(["bun", "run", CLI, "shell"], {
      stdout: "pipe",
      stderr: "pipe",
    });

    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain(
      "error: rig shell requires a session name or id",
    );
  });

  test("builds interactive bash argv from the runtime session filesystem", () => {
    process.env.RIG_BWRAP = "/custom/bin/bwrap";
    delete process.env.KIT_BWRAP;
    process.env.TERM = "xterm-kitty";

    expect(
      sessionShellArgs({
        id: "s1",
        agent: "devops",
        backend: "nix",
        status: "running",
        fs: {
          rootStorePath: "/nix/store/abc-root",
          homeDir: "/data/sessions/s1/home",
          workdirHostPath: "/host/project",
        },
      }),
    ).toEqual([
      "/custom/bin/bwrap",
      "--clearenv",
      "--ro-bind",
      "/nix/store/abc-root",
      "/",
      "--dir",
      "/home",
      "--dir",
      "/home/agent",
      "--tmpfs",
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
      "--setenv",
      "TMPDIR",
      "/tmp",
      "--setenv",
      "XDG_CACHE_HOME",
      "/home/agent/.cache",
      "--setenv",
      "XDG_STATE_HOME",
      "/home/agent/.local/state",
      "--setenv",
      "XDG_DATA_HOME",
      "/home/agent/.local/share",
      "--setenv",
      "TERM",
      "xterm-kitty",
      "--setenv",
      "SHELL",
      "/bin/bash",
      "--setenv",
      "PS1",
      "rig> ",
      "--setenv",
      "RIG_SESSION_ID",
      "s1",
      "--setenv",
      "RIG_SESSION_NAME",
      "",
      "--setenv",
      "RIG_AGENT",
      "devops",
      "--setenv",
      "KIT_SESSION_ID",
      "s1",
      "--setenv",
      "KIT_SESSION_NAME",
      "",
      "--setenv",
      "KIT_AGENT",
      "devops",
      "/bin/bash",
      "-i",
    ]);
  });

  test("injects secretspec values into the sandbox env", () => {
    process.env.RIG_BWRAP = "/custom/bin/bwrap";
    delete process.env.KIT_BWRAP;
    const argv = sessionShellArgs(
      {
        id: "s1",
        agent: "deepwriter",
        backend: "nix",
        status: "running",
        fs: {
          rootStorePath: "/nix/store/abc-root",
          homeDir: "/data/sessions/s1/home",
          workdirHostPath: "/host/project",
        },
      },
      { DEEPSEEK_API_KEY: "sk-test" },
    );
    expect(argv.join(" ")).toContain("--setenv DEEPSEEK_API_KEY sk-test");
  });

  test("rejects sessions without a prepared filesystem", async () => {
    expect(
      enterSessionShell({
        id: "legacy",
        agent: "devops",
        backend: "nix",
        status: "running",
      }),
    ).rejects.toThrow("session legacy has no prepared filesystem");
  });

  test("refuses sessions that are not live, like attach does", () => {
    for (const status of ["stopped", "failed", "suspended"]) {
      expect(() =>
        sessionShellArgs({
          id: "s1",
          name: "review",
          agent: "devops",
          backend: "nix",
          status,
          fs: {
            rootStorePath: "/nix/store/abc-root",
            homeDir: "/data/sessions/s1/home",
            workdirHostPath: "/host/project",
          },
        }),
      ).toThrow(`session review status is '${status}'`);
    }
  });

  test("points suspended sessions at resume", () => {
    expect(() =>
      sessionShellArgs({
        id: "s1",
        agent: "devops",
        backend: "nix",
        status: "suspended",
        fs: {
          rootStorePath: "/nix/store/abc-root",
          homeDir: "/data/sessions/s1/home",
          workdirHostPath: "/host/project",
        },
      }),
    ).toThrow("rig session resume s1");
  });

  test("idle sessions stay enterable", () => {
    expect(
      sessionShellArgs({
        id: "s1",
        agent: "devops",
        backend: "nix",
        status: "idle",
        fs: {
          rootStorePath: "/nix/store/abc-root",
          homeDir: "/data/sessions/s1/home",
          workdirHostPath: "/host/project",
        },
      }).slice(-2),
    ).toEqual(["/bin/bash", "-i"]);
  });

  test("names the missing path when the session filesystem is gone", async () => {
    const present = mkdtempSync(join(tmpdir(), "kit-shell-fs-"));
    try {
      expect(
        enterSessionShell({
          id: "s1",
          agent: "devops",
          backend: "nix",
          status: "running",
          fs: {
            rootStorePath: present,
            homeDir: join(present, "gone-home"),
            workdirHostPath: present,
          },
        }),
      ).rejects.toThrow(`home missing at ${join(present, "gone-home")}`);
    } finally {
      rmSync(present, { recursive: true, force: true });
    }
  });
});
