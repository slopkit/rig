import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  bwrapEnterArgs,
  formatBwrapSpawnHint,
  hostCommandOverlay,
  hostResolverBinds,
  resolveBwrap,
  SESSION_TLS_ENV,
} from "../src/bwrap.ts";

const BINDS = [
  "--ro-bind",
  "/nix/store/abc-root",
  "/",
  ...hostResolverBinds(),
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
  ...Object.entries(SESSION_TLS_ENV).flatMap(([key, value]) => [
    "--setenv",
    key,
    value,
  ]),
];

const SHELL_OVERLAY = hostCommandOverlay(["/bin/bash"]);

const session = {
  rootStorePath: "/nix/store/abc-root",
  homeDir: "/data/sessions/s1/home",
  workdirHostPath: "/host/project",
  command: ["/bin/bash", "-i"],
};

describe("bwrapEnterArgs", () => {
  let previousKitBwrap: string | undefined;
  let previousRigBwrap: string | undefined;
  let previousKeepEnv: string | undefined;
  let previousRigKeepEnv: string | undefined;
  let previousTerm: string | undefined;

  beforeEach(() => {
    previousKitBwrap = process.env.KIT_BWRAP;
    previousRigBwrap = process.env.RIG_BWRAP;
    previousKeepEnv = process.env.KIT_BWRAP_KEEP_ENV;
    previousRigKeepEnv = process.env.RIG_BWRAP_KEEP_ENV;
    previousTerm = process.env.TERM;
    process.env.RIG_BWRAP = "/custom/bin/bwrap";
    delete process.env.KIT_BWRAP;
    process.env.TERM = "xterm-kitty";
    delete process.env.KIT_BWRAP_KEEP_ENV;
    delete process.env.RIG_BWRAP_KEEP_ENV;
  });

  afterEach(() => {
    restore("KIT_BWRAP", previousKitBwrap);
    restore("RIG_BWRAP", previousRigBwrap);
    restore("KIT_BWRAP_KEEP_ENV", previousKeepEnv);
    restore("RIG_BWRAP_KEEP_ENV", previousRigKeepEnv);
    restore("TERM", previousTerm);
  });

  test("resolves ./ command paths against the session home", () => {
    const argv = bwrapEnterArgs({
      ...session,
      command: ["bash", "./harness/opencode/acp.sh"],
    });
    expect(argv.slice(-2)).toEqual([
      "bash",
      "/home/agent/harness/opencode/acp.sh",
    ]);
    expect(argv).not.toContain("./harness/opencode/acp.sh");
  });

  test("overlays host resolver files and points TLS at the session CA bundle", () => {
    const argv = bwrapEnterArgs(session);
    expect(argv).toEqual(expect.arrayContaining(hostResolverBinds()));
    expect(argv).toEqual(
      expect.arrayContaining(["--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf"]),
    );
    expect(argv).not.toEqual(expect.arrayContaining(["--tmpfs", "/etc"]));
    expect(argv.join(" ")).toContain("--setenv SSL_CERT_FILE /etc/ssl/certs/ca-bundle.crt");
    expect(argv.join(" ")).toContain("--setenv NIX_SSL_CERT_FILE /etc/ssl/certs/ca-bundle.crt");
    expect(argv.join(" ")).toContain("--setenv NODE_EXTRA_CA_CERTS /etc/ssl/certs/ca-bundle.crt");
  });

  test("binds the nix store that contains the session root", () => {
    const root = "/data/store/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-root";
    const argv = bwrapEnterArgs({
      ...session,
      rootStorePath: root,
    });
    const i = argv.indexOf("/data/store/nix/store");
    expect(i).toBeGreaterThan(0);
    expect(argv.slice(i - 1, i + 2)).toEqual([
      "--ro-bind",
      "/data/store/nix/store",
      "/nix/store",
    ]);
  });

  test("overlays the host shell so a dangling root /bin/bash still runs", () => {
    expect(SHELL_OVERLAY[0]).toBe("--ro-bind");
    expect(SHELL_OVERLAY[1]).toBe(SHELL_OVERLAY[2]);
    const argv = bwrapEnterArgs(session);
    expect(argv.slice(-5, -2)).toEqual(SHELL_OVERLAY);
  });

  test("skips host overlay when the session root already has a working command", () => {
    const root = mkdtempSync(join(tmpdir(), "kit-bwrap-working-bash-"));
    const storeDir = join(
      root,
      "nix",
      "store",
      "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bash-interactive",
      "bin",
    );
    mkdirSync(storeDir, { recursive: true });
    mkdirSync(join(root, "bin"), { recursive: true });
    writeFileSync(join(storeDir, "bash"), "");
    symlinkSync(
      "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bash-interactive/bin/bash",
      join(root, "bin", "bash"),
    );

    expect(hostCommandOverlay(["/bin/bash"], root)).toEqual([]);

    const argv = bwrapEnterArgs({
      ...session,
      rootStorePath: root,
    });
    expect(argv.slice(-2)).toEqual(["/bin/bash", "-i"]);
    expect(argv.includes(SHELL_OVERLAY[1] ?? "")).toBe(false);
  });

  test("skips host overlay when the shared dest store has the bash symlink target", () => {
    const dest = mkdtempSync(join(tmpdir(), "kit-bwrap-shared-store-"));
    const bashName = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-bash-interactive";
    const root = join(dest, "nix", "store", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-root");
    const bashBin = join(dest, "nix", "store", bashName, "bin");
    mkdirSync(bashBin, { recursive: true });
    mkdirSync(join(root, "bin"), { recursive: true });
    mkdirSync(join(root, "nix", "store"), { recursive: true });
    writeFileSync(join(bashBin, "bash"), "");
    symlinkSync(`/nix/store/${bashName}/bin/bash`, join(root, "bin", "bash"));

    expect(hostCommandOverlay(["/bin/bash"], root)).toEqual([]);

    const argv = bwrapEnterArgs({
      ...session,
      rootStorePath: root,
    });
    expect(argv.slice(-2)).toEqual(["/bin/bash", "-i"]);
    expect(argv.includes(SHELL_OVERLAY[1] ?? "")).toBe(false);
  });

  test("builds argv with session root binds and command", () => {
    expect(bwrapEnterArgs({ ...session, clearEnv: false })).toEqual([
      "/custom/bin/bwrap",
      ...BINDS,
      ...SHELL_OVERLAY,
      SHELL_OVERLAY[1] ?? "/bin/bash",
      "-i",
    ]);
  });

  test("clears the host environment by default and sets a minimal one", () => {
    expect(bwrapEnterArgs(session)).toEqual([
      "/custom/bin/bwrap",
      "--clearenv",
      ...BINDS,
      "--setenv",
      "TERM",
      "xterm-kitty",
      ...SHELL_OVERLAY,
      SHELL_OVERLAY[1] ?? "/bin/bash",
      "-i",
    ]);
  });

  test("passes declared env through --setenv instead of the host env", () => {
    const argv = bwrapEnterArgs({
      ...session,
      clearEnv: true,
      env: { KIT_SESSION_ID: "s1", GITLAB_API_URL: "https://gitlab.com/api/v4" },
    });

    expect(argv).toContain("--clearenv");
    expect(argv.join(" ")).toContain("--setenv KIT_SESSION_ID s1");
    expect(argv.join(" ")).toContain(
      "--setenv GITLAB_API_URL https://gitlab.com/api/v4",
    );
    expect(argv.slice(-2)).toEqual([SHELL_OVERLAY[1] ?? "/bin/bash", "-i"]);
  });

  test("RIG_BWRAP_KEEP_ENV=1 keeps the host environment for debugging", () => {
    process.env.RIG_BWRAP_KEEP_ENV = "1";

    const argv = bwrapEnterArgs({ ...session, clearEnv: true });

    expect(argv).not.toContain("--clearenv");
    expect(argv).toEqual([
      "/custom/bin/bwrap",
      ...BINDS,
      ...SHELL_OVERLAY,
      SHELL_OVERLAY[1] ?? "/bin/bash",
      "-i",
    ]);
  });

  test("resolveBwrap errors when RIG_BWRAP is unset and bwrap is not on PATH", () => {
    delete process.env.KIT_BWRAP;
    delete process.env.RIG_BWRAP;
    const previousPath = process.env.PATH;
    process.env.PATH = "";
    try {
      expect(() =>
        resolveBwrap({
          env: { HOME: "/tmp/no-home-here" },
          which: () => null,
          exists: () => false,
        }),
      ).toThrow(/RIG_BWRAP/);
    } finally {
      restore("PATH", previousPath);
    }
  });

  test("resolveBwrap uses nix-portable's bundled static bwrap", () => {
    delete process.env.KIT_BWRAP;
    delete process.env.RIG_BWRAP;
    const bundled = "/home/agent/.nix-portable/bin/bwrap";
    expect(
      resolveBwrap({
        env: { HOME: "/home/agent" },
        which: () => null,
        exists: (p) => p === bundled,
      }),
    ).toBe(bundled);
  });

  test("formatBwrapSpawnHint names Ubuntu AppArmor uid-map denials", () => {
    expect(formatBwrapSpawnHint("bwrap: setting up uid map: Permission denied")).toMatch(
      /apparmor_restrict_unprivileged_userns/,
    );
    expect(formatBwrapSpawnHint("flue: missing FLUE_DATABASE_URL")).toBe("");
  });

  test("integration: enters a generated root with home content and script", () => {
    // beforeEach installs a fake binary for the argv tests; this one needs real bwrap.
    restore("KIT_BWRAP", previousKitBwrap);
    restore("RIG_BWRAP", previousRigBwrap);
    restore("TERM", previousTerm);
    const bwrap = process.env.RIG_BWRAP || process.env.KIT_BWRAP || Bun.which("bwrap");
    const root = process.env.RIG_BWRAP_TEST_ROOT || process.env.KIT_BWRAP_TEST_ROOT;
    if (!bwrap || !root) return;

    const home = mkdtempSync(join(tmpdir(), "kit-bwrap-home-"));
    const workdir = mkdtempSync(join(tmpdir(), "kit-bwrap-wd-"));
    writeFileSync(join(home, "compose.json"), "{}\n");

    const argv = bwrapEnterArgs({
      rootStorePath: root,
      homeDir: home,
      workdirHostPath: workdir,
      env: { KIT_SESSION_ID: "integration" },
      command: [
        "/bin/bash",
        "-c",
        'echo "$HOME"; pwd; command -v script; echo "$KIT_SESSION_ID"; ' +
          'echo "${KIT_BWRAP_SECRET_PROBE:-unset}"; test -f "$HOME/compose.json"; ' +
          'mkdir -p /tmp/opencode && test -w /tmp/opencode',
      ],
    });

    const result = spawnSync(argv[0], argv.slice(1), {
      encoding: "utf8",
      env: { ...process.env, KIT_BWRAP_SECRET_PROBE: "leaked" },
    });
    expect(result.status).toBe(0);
    const lines = result.stdout.trim().split("\n");
    expect(lines[0]).toBe("/home/agent");
    expect(lines[1]).toBe("/home/agent/workdir");
    expect(lines[2]).toBe("/bin/script");
    expect(lines[3]).toBe("integration");
    expect(lines[4]).toBe("unset");
  });
});

function restore(key: string, value: string | undefined): void {
  if (value === undefined) delete process.env[key];
  else process.env[key] = value;
}
