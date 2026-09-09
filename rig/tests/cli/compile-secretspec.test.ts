import { describe, expect, test } from "bun:test";
import { chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { rigCompileBunArgv } from "../../src/lib/compile-rig.ts";

const ROOT = join(import.meta.dir, "../../..");
const linuxGnu = process.platform === "linux" && process.arch === "x64";

describe("compiled rig secretspec NAPI", () => {
  test.skipIf(!linuxGnu)(
    "single-file binary loads the secretspec addon on publish",
    () => {
      // Host compile (no --target) so the binary can run on this NixOS
      // machine. Portable FHS output is covered by compile-portable.test.ts.
      const outfile = join(tmpdir(), `rig-napi-${process.pid}-${Date.now()}`);
      const build = Bun.spawnSync(
        rigCompileBunArgv({
          outfile,
          version: "test",
          date: "test",
          sha: "test",
        }),
        { cwd: ROOT, stdout: "pipe", stderr: "pipe" },
      );
      expect(build.exitCode).toBe(0);
      chmodSync(outfile, 0o755);
      const env = { ...process.env };
      delete env.RIG_RELEASE_VERSION;
      delete env.RIG_BUILD_DATE;
      delete env.RIG_BUILD_SHA;
      delete env.CI_COMMIT_SHA;
      const version = Bun.spawnSync([outfile, "version"], {
        cwd: tmpdir(),
        env,
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(version.stdout.toString().trim()).toBe(
        ["version: test", "built: test", "commit: test"].join("\n"),
      );
      const run = Bun.spawnSync([outfile, "publish"], {
        cwd: ROOT,
        stdout: "pipe",
        stderr: "pipe",
      });
      const text = `${run.stdout}${run.stderr}`;
      expect(text).not.toContain("failed to load the secretspec native addon");
      expect(text).toContain("publish requires an image or --all");
    },
    180_000,
  );
});
