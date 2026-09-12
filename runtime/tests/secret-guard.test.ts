import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  applySecretGuard,
  buildSecretMap,
  fakeSecret,
  guestSecretEnv,
  serializeSecretMap,
  stopSecretGuardSocket,
  type SecretGuardConfig,
} from "../src/secret-guard.ts";

describe("secret-guard fakes", () => {
  test("keeps GitLab / GitHub / OpenAI-style prefixes and length", () => {
    const sid = "sess-1";
    expect(fakeSecret(sid, "GITLAB_TOKEN", "glpat-abcdefghijklmnop")).toMatch(
      /^glpat-/,
    );
    expect(fakeSecret(sid, "GITLAB_TOKEN", "glpat-abcdefghijklmnop").length).toBe(
      "glpat-abcdefghijklmnop".length,
    );
    expect(fakeSecret(sid, "GITHUB_TOKEN", "ghp_0123456789abcdef").length).toBe(
      "ghp_0123456789abcdef".length,
    );
    expect(fakeSecret(sid, "GITHUB_TOKEN", "ghp_0123456789abcdef").startsWith("ghp_")).toBe(
      true,
    );
    expect(fakeSecret(sid, "KEY", "sk-live-abcdefghijklmnopqrstuv").startsWith("sk-")).toBe(
      true,
    );
  });

  test("is stable for the same session and name", () => {
    const real = "glpat-abcdefghijklmnop";
    expect(fakeSecret("s1", "GITLAB_TOKEN", real)).toBe(
      fakeSecret("s1", "GITLAB_TOKEN", real),
    );
    expect(fakeSecret("s1", "GITLAB_TOKEN", real)).not.toBe(
      fakeSecret("s2", "GITLAB_TOKEN", real),
    );
  });

  test("guest env is fake unless the process id is privileged", () => {
    const config: SecretGuardConfig = {
      enabled: true,
      protect: ["GITLAB_TOKEN", "GITLAB_HOST"],
      privileged: ["harness:opencode", "mcp:gitlab"],
    };
    const values = { GITLAB_TOKEN: "glpat-abcdefghijklmnop", GITLAB_HOST: "gitlab.com" };
    const map = buildSecretMap("s1", config.protect, values);
    const fake = map.find((p) => p.name === "GITLAB_TOKEN")!.fake;
    expect(
      guestSecretEnv(config, "harness:opencode", values, map).GITLAB_TOKEN,
    ).toBe("glpat-abcdefghijklmnop");
    expect(guestSecretEnv(config, "service:flue", values, map).GITLAB_TOKEN).toBe(fake);
    expect(guestSecretEnv(config, "mcp:gitlab", values, map).GITLAB_TOKEN).toBe(
      "glpat-abcdefghijklmnop",
    );
    expect(serializeSecretMap(map)).toContain("GITLAB_TOKEN\t");
  });

  test("rejects a fake that matches another real", () => {
    expect(() =>
      buildSecretMap("s", ["A", "B"], {
        A: "glpat-aaaaaaaaaaaaaaaa",
        B: fakeSecret("s", "A", "glpat-aaaaaaaaaaaaaaaa"),
      }),
    ).toThrow(/collides with another real/);
  });
});

describe("applySecretGuard", () => {
  const dirs: string[] = [];
  afterEach(() => {
    stopSecretGuardSocket("s1");
    for (const dir of dirs) rmSync(dir, { recursive: true, force: true });
    dirs.length = 0;
  });

  function fixture(): { root: string; home: string } {
    const root = mkdtempSync(join(tmpdir(), "secret-guard-"));
    dirs.push(root);
    mkdirSync(join(root, "lib"));
    writeFileSync(join(root, "lib", "libsecretguard.so"), "so");
    const home = join(root, "home");
    mkdirSync(home);
    writeFileSync(
      join(home, "secret-guard.json"),
      JSON.stringify({
        enabled: true,
        protect: ["GITLAB_TOKEN"],
        privileged: ["harness:opencode"],
      }),
    );
    return { root, home };
  }

  test("fakes unprivileged env and leaves privileged reals", async () => {
    const { root, home } = fixture();
    const env = { GITLAB_TOKEN: "glpat-abcdefghijklmnop" };
    const flue = await applySecretGuard({
      sessionId: "s1",
      homeDir: home,
      rootStorePath: root,
      processId: "service:flue",
      env,
    });
    expect(flue.env.GITLAB_TOKEN).not.toBe("glpat-abcdefghijklmnop");
    expect(flue.env.GITLAB_TOKEN.startsWith("glpat-")).toBe(true);
    expect(flue.env.LD_PRELOAD).toBe("/lib/libsecretguard.so");
    expect(flue.extraArgs).toContain("/run/secret-guard.sock");
    expect(flue.extraArgs).toContain("--tmpfs");

    const oc = await applySecretGuard({
      sessionId: "s1",
      homeDir: home,
      rootStorePath: root,
      processId: "harness:opencode",
      env,
    });
    expect(oc.env.GITLAB_TOKEN).toBe("glpat-abcdefghijklmnop");
    expect(oc.env.LD_PRELOAD).toBe("/lib/libsecretguard.so");

    const raw = await applySecretGuard({
      sessionId: "s1",
      homeDir: home,
      rootStorePath: root,
      processId: "shell",
      env,
      raw: true,
    });
    expect(raw.env.GITLAB_TOKEN).toBe("glpat-abcdefghijklmnop");
    expect(raw.extraArgs).toEqual([]);
  });
});
