import { describe, expect, test, beforeEach, afterEach, spyOn } from "bun:test";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  assertSafeCloneRef,
  assertSafeCloneUrl,
  cloneGitEnv,
  kitDataDir,
  prepareSessionFs,
  sessionFsLayout,
} from "../src/session-fs.ts";

describe("session-fs", () => {
  let data: string;
  beforeEach(() => {
    data = mkdtempSync(join(tmpdir(), "kit-data-"));
    process.env.KIT_DATA_DIR = data;
  });
  afterEach(() => {
    rmSync(data, { recursive: true, force: true });
    delete process.env.KIT_DATA_DIR;
  });

  test("layout paths under KIT_DATA_DIR/sessions/<id>", () => {
    const l = sessionFsLayout("abc");
    expect(l.sessionDir).toBe(join(data, "sessions", "abc"));
    expect(l.homeDir).toBe(join(data, "sessions", "abc", "home"));
    expect(l.workdirDir).toBe(join(data, "sessions", "abc", "workdir"));
  });

  test("prepareSessionFs seeds home from materialize and binds host workdir", async () => {
    const mat = mkdtempSync(join(tmpdir(), "mat-"));
    writeFileSync(join(mat, "compose.json"), '{"name":"t"}');
    mkdirSync(join(mat, "skills"), { recursive: true });
    const hostWd = mkdtempSync(join(tmpdir(), "wd-"));
    writeFileSync(join(hostWd, "README"), "hi");
    const root = mkdtempSync(join(tmpdir(), "root-"));
    const prepared = await prepareSessionFs({
      sessionId: "s1",
      workdir: { kind: "host", path: hostWd },
      rootStorePath: root,
      materializeStorePath: mat,
    });
    expect(existsSync(join(prepared.homeDir, "compose.json"))).toBe(true);
    expect(existsSync(join(prepared.homeDir, "workdir"))).toBe(false);
    expect(prepared.workdirHostPath).toBe(hostWd);
    expect(readFileSync(sessionFsLayout("s1").rootPathFile, "utf8").trim()).toBe(root);
  });

  test("prepareSessionFs reflink-copies copies.json dests into a writable home tree", async () => {
    const store = mkdtempSync(join(tmpdir(), "dest-store-"));
    const pkgHash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const rootHash = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const pkg = join(store, "nix", "store", `${pkgHash}-pkg`, "lib", "node_modules");
    mkdirSync(pkg, { recursive: true });
    writeFileSync(join(pkg, "marker.txt"), "from-store\n");
    chmodSync(join(pkg, "marker.txt"), 0o444);
    const root = join(store, "nix", "store", `${rootHash}-root`);
    mkdirSync(root, { recursive: true });

    const mat = mkdtempSync(join(tmpdir(), "mat-"));
    mkdirSync(join(mat, ".config", "opencode"), { recursive: true });
    writeFileSync(
      join(mat, "copies.json"),
      JSON.stringify({
        ".config/opencode/node_modules": `/nix/store/${pkgHash}-pkg/lib/node_modules`,
      }),
    );
    symlinkSync(
      `/nix/store/${pkgHash}-pkg/lib/node_modules`,
      join(mat, ".config", "opencode", "node_modules"),
    );
    const hostWd = mkdtempSync(join(tmpdir(), "wd-"));
    try {
      const prepared = await prepareSessionFs({
        sessionId: "cow",
        workdir: { kind: "host", path: hostWd },
        rootStorePath: root,
        materializeStorePath: mat,
      });
      const dest = join(prepared.homeDir, ".config", "opencode", "node_modules");
      expect(lstatSync(dest).isSymbolicLink()).toBe(false);
      expect(readFileSync(join(dest, "marker.txt"), "utf8")).toBe("from-store\n");
      writeFileSync(join(dest, "scratch.txt"), "ok\n");
    } finally {
      rmSync(store, { recursive: true, force: true });
      rmSync(mat, { recursive: true, force: true });
      rmSync(hostWd, { recursive: true, force: true });
    }
  });

  test("prepareSessionFs replaces copies.json symlinks under read-only store dirs", async () => {
    const store = mkdtempSync(join(tmpdir(), "dest-store-ro-"));
    const pkgHash = "cccccccccccccccccccccccccccccccc";
    const rootHash = "dddddddddddddddddddddddddddddddd";
    const pkg = join(store, "nix", "store", `${pkgHash}-pkg`, "lib", "node_modules");
    mkdirSync(pkg, { recursive: true });
    writeFileSync(join(pkg, "marker.txt"), "from-store\n");
    const root = join(store, "nix", "store", `${rootHash}-root`);
    mkdirSync(root, { recursive: true });

    const mat = mkdtempSync(join(tmpdir(), "mat-ro-"));
    mkdirSync(join(mat, ".cache"));
    writeFileSync(
      join(mat, "copies.json"),
      JSON.stringify({
        ".cache/opencode": `/nix/store/${pkgHash}-pkg/lib/node_modules`,
      }),
    );
    symlinkSync(
      `/nix/store/${pkgHash}-pkg/lib/node_modules`,
      join(mat, ".cache", "opencode"),
    );
    // Mimic /nix/store: a read-only parent dir guarding a copies.json symlink.
    chmodSync(join(mat, ".cache"), 0o555);
    const hostWd = mkdtempSync(join(tmpdir(), "wd-ro-"));
    try {
      const prepared = await prepareSessionFs({
        sessionId: "cow-ro",
        workdir: { kind: "host", path: hostWd },
        rootStorePath: root,
        materializeStorePath: mat,
      });
      const dest = join(prepared.homeDir, ".cache", "opencode");
      expect(lstatSync(dest).isSymbolicLink()).toBe(false);
      expect(readFileSync(join(dest, "marker.txt"), "utf8")).toBe("from-store\n");
      writeFileSync(join(dest, "scratch.txt"), "ok\n");
    } finally {
      chmodSync(join(mat, ".cache"), 0o755);
      rmSync(store, { recursive: true, force: true });
      rmSync(mat, { recursive: true, force: true });
      rmSync(hostWd, { recursive: true, force: true });
    }
  });

  test("prepareSessionFs leaves the home writable after a read-only store copy", async () => {
    const mat = mkdtempSync(join(tmpdir(), "mat-"));
    mkdirSync(join(mat, "skills", "demo"), { recursive: true });
    writeFileSync(join(mat, "skills", "demo", "SKILL.md"), "# demo");
    writeFileSync(join(mat, "mcp.json"), "{}");
    // Mimic /nix/store permissions: read-only files inside read-only dirs.
    chmodSync(join(mat, "skills", "demo", "SKILL.md"), 0o444);
    chmodSync(join(mat, "mcp.json"), 0o444);
    chmodSync(join(mat, "skills", "demo"), 0o555);
    chmodSync(join(mat, "skills"), 0o555);

    const hostWd = mkdtempSync(join(tmpdir(), "wd-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    try {
      const prepared = await prepareSessionFs({
        sessionId: "writable",
        workdir: { kind: "host", path: hostWd },
        rootStorePath: root,
        materializeStorePath: mat,
      });

      writeFileSync(join(prepared.homeDir, ".bash_history"), "echo hi\n");
      writeFileSync(join(prepared.homeDir, "mcp.json"), '{"mcpServers":{}}');
      writeFileSync(join(prepared.homeDir, "skills", "demo", "SKILL.md"), "# edited");
      writeFileSync(join(prepared.homeDir, "skills", "demo", "notes.md"), "scratch");

      expect(readFileSync(join(prepared.homeDir, "skills", "demo", "SKILL.md"), "utf8")).toBe(
        "# edited",
      );
    } finally {
      chmodSync(join(mat, "skills"), 0o755);
      chmodSync(join(mat, "skills", "demo"), 0o755);
      rmSync(mat, { recursive: true, force: true });
      rmSync(hostWd, { recursive: true, force: true });
      rmSync(root, { recursive: true, force: true });
    }
  });

  describe("clone workdir argument safety", () => {
    test("rejects urls git would read as options or unknown transports", () => {
      for (const url of [
        "--upload-pack=touch /tmp/pwned",
        "-u touch /tmp/pwned",
        "--config=core.sshCommand=touch /tmp/pwned",
        "ext::sh -c 'touch /tmp/pwned'",
        "javascript://evil",
        "",
        "https://example.com/a repo.git",
      ]) {
        expect(() => assertSafeCloneUrl(url)).toThrow();
      }
    });

    test("accepts the supported transports", () => {
      for (const url of [
        "https://example.com/org/repo.git",
        "http://example.com/org/repo.git",
        "ssh://git@example.com/org/repo.git",
        "git://example.com/org/repo.git",
        "git+ssh://git@example.com/org/repo.git",
        "file:///srv/git/repo.git",
        "git@example.com:org/repo.git",
      ]) {
        expect(() => assertSafeCloneUrl(url)).not.toThrow();
      }
    });

    test("rejects refs that look like options", () => {
      expect(() => assertSafeCloneRef("--upload-pack=touch /tmp/pwned")).toThrow(
        "looks like an option",
      );
      expect(() => assertSafeCloneRef("main")).not.toThrow();
    });

    test("prepareSessionFs refuses a malicious clone url without spawning git", async () => {
      const mat = mkdtempSync(join(tmpdir(), "mat-"));
      const root = mkdtempSync(join(tmpdir(), "root-"));
      const spawn = spyOn(Bun, "spawn");

      try {
        await expect(
          prepareSessionFs({
            sessionId: "evil",
            workdir: {
              kind: "clone",
              url: "--upload-pack=touch /tmp/kit-pwned",
            },
            rootStorePath: root,
            materializeStorePath: mat,
          }),
        ).rejects.toThrow("looks like an option");
        expect(spawn).not.toHaveBeenCalled();
      } finally {
        spawn.mockRestore();
        rmSync(mat, { recursive: true, force: true });
        rmSync(root, { recursive: true, force: true });
      }
    });

    test("cloneGitEnv puts Basic oauth2 auth in a git extraHeader, not argv", () => {
      const env = cloneGitEnv("glpat-secret", "gitlab.techtailors.net", {});
      expect(env.GIT_CONFIG_KEY_0).toBe(
        "http.https://gitlab.techtailors.net/.extraHeader",
      );
      // GitLab git HTTP expects Basic auth; PRIVATE-TOKEN is API-only and
      // leaves git prompting for a username (session create then fails).
      expect(env.GIT_CONFIG_VALUE_0).toBe(
        `Authorization: Basic ${Buffer.from("oauth2:glpat-secret").toString("base64")}`,
      );
    });

    test("clone uses GITLAB_TOKEN from the agency layer via env, not argv", async () => {
      const mat = mkdtempSync(join(tmpdir(), "mat-"));
      const root = mkdtempSync(join(tmpdir(), "root-"));
      let seenEnv: NodeJS.ProcessEnv | undefined;
      const spawn = spyOn(Bun, "spawn").mockImplementation(((cmd, opts) => {
        seenEnv = opts?.env;
        return {
          exited: Promise.resolve(0),
          stderr: new Response("").body,
        } as unknown as ReturnType<typeof Bun.spawn>;
      }) as typeof Bun.spawn);

      try {
        await prepareSessionFs({
          sessionId: "auth-clone",
          workdir: {
            kind: "clone",
            url: "https://gitlab.techtailors.net/org/repo.git",
          },
          rootStorePath: root,
          materializeStorePath: mat,
          cloneToken: "glpat-secret",
          gitlabHost: "gitlab.techtailors.net",
        });
        const argv = spawn.mock.calls[0]![0] as string[];
        expect(argv.join(" ")).not.toContain("glpat-secret");
        expect(seenEnv?.GIT_CONFIG_VALUE_0).toBe(
          `Authorization: Basic ${Buffer.from("oauth2:glpat-secret").toString("base64")}`,
        );
      } finally {
        spawn.mockRestore();
        rmSync(mat, { recursive: true, force: true });
        rmSync(root, { recursive: true, force: true });
      }
    });

    test("clone argv separates options from positionals with --", async () => {
      const mat = mkdtempSync(join(tmpdir(), "mat-"));
      const root = mkdtempSync(join(tmpdir(), "root-"));
      const spawn = spyOn(Bun, "spawn").mockImplementation(
        (() =>
          ({
            exited: Promise.resolve(0),
            stderr: new Response("").body,
          }) as unknown as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
      );

      try {
        await prepareSessionFs({
          sessionId: "clone",
          workdir: {
            kind: "clone",
            url: "https://example.com/org/repo.git",
            ref: "main",
          },
          rootStorePath: root,
          materializeStorePath: mat,
        });

        const argv = spawn.mock.calls[0]![0] as string[];
        expect(argv).toEqual([
          "git",
          "clone",
          "--depth",
          "1",
          "--branch",
          "main",
          "--",
          "https://example.com/org/repo.git",
          ".",
        ]);
        const blob = JSON.stringify(argv);
        expect(blob).not.toContain("glpat-");
      } finally {
        spawn.mockRestore();
        rmSync(mat, { recursive: true, force: true });
        rmSync(root, { recursive: true, force: true });
      }
    });

    test("starts git clone before the home tree is copied", async () => {
      const mat = mkdtempSync(join(tmpdir(), "mat-"));
      writeFileSync(join(mat, "compose.json"), '{"name":"t"}');
      const root = mkdtempSync(join(tmpdir(), "root-"));
      let homeHadCompose = true;
      const spawn = spyOn(Bun, "spawn").mockImplementation(((cmd, opts) => {
        const home = join(data, "sessions", "clone-first", "home");
        homeHadCompose = existsSync(join(home, "compose.json"));
        return {
          exited: Promise.resolve(0),
          stderr: new Response("").body,
        } as unknown as ReturnType<typeof Bun.spawn>;
      }) as typeof Bun.spawn);

      try {
        await prepareSessionFs({
          sessionId: "clone-first",
          workdir: {
            kind: "clone",
            url: "https://example.com/org/repo.git",
          },
          rootStorePath: root,
          materializeStorePath: mat,
        });
        expect(homeHadCompose).toBe(false);
        expect(existsSync(join(data, "sessions", "clone-first", "home", "compose.json"))).toBe(
          true,
        );
      } finally {
        spawn.mockRestore();
        rmSync(mat, { recursive: true, force: true });
        rmSync(root, { recursive: true, force: true });
      }
    });
  });
});
