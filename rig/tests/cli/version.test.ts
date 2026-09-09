import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { rigCompileBunArgv } from "../../src/lib/compile-rig.ts";
import {
  bumpSemver,
  formatVersion,
  maxSemver,
  replacePackageVersion,
} from "../../src/lib/release-version.ts";

describe("bumpSemver", () => {
  test("increments patch, minor, and major", () => {
    expect(bumpSemver("0.3.22", "patch")).toBe("0.3.23");
    expect(bumpSemver("0.3.22", "minor")).toBe("0.4.0");
    expect(bumpSemver("0.3.22", "major")).toBe("1.0.0");
  });
});

describe("maxSemver", () => {
  test("picks the highest version among components", () => {
    expect(maxSemver(["0.1.0", "0.3.22", "0.2.0"])).toBe("0.3.22");
  });
});

describe("replacePackageVersion", () => {
  test("rewrites only the top-level version", () => {
    const next = replacePackageVersion(
      `{\n  "name": "rig",\n  "version": "0.1.0",\n  "dependencies": {}\n}\n`,
      "0.3.23",
    );
    expect(next).toContain('"version": "0.3.23"');
    expect(next).toContain('"name": "rig"');
  });
});

describe("formatVersion", () => {
  test("prints release version, build date, and git sha", () => {
    expect(
      formatVersion({
        version: "0.3.23",
        date: "2026-09-09T19:42:00Z",
        sha: "abc123def",
      }),
    ).toBe(
      ["version: 0.3.23", "built: 2026-09-09T19:42:00Z", "commit: abc123def"].join(
        "\n",
      ),
    );
  });
});

describe("compile-time version bake", () => {
  test("bun --define inlines RIG_* so version works without env or a VERSION file", () => {
    const dir = join(tmpdir(), `rig-version-bake-${process.pid}`);
    mkdirSync(dir, { recursive: true });
    try {
      const src = join(import.meta.dir, "../../src/lib/release-version.ts");
      const entry = join(dir, "print.ts");
      const outfile = join(dir, "print.mjs");
      writeFileSync(
        entry,
        `import { formatVersion, resolveBuildInfo } from ${JSON.stringify(src)};
console.log(formatVersion(resolveBuildInfo(${JSON.stringify(dir)})));
`,
      );
      const argv = [
        "bun",
        "build",
        "--target=bun",
        `--outfile=${outfile}`,
        ...rigCompileBunArgv({
          outfile,
          version: "9.9.9",
          date: "1970-01-01T00:00:00Z",
          sha: "deadbeef",
          entry,
        }).flatMap((arg, i, all) =>
          arg === "--define" || all[i - 1] === "--define" ? [arg] : [],
        ),
        entry,
      ];
      const build = Bun.spawnSync(argv, { stdout: "pipe", stderr: "pipe" });
      expect(build.exitCode).toBe(0);
      const env = { ...process.env };
      delete env.RIG_RELEASE_VERSION;
      delete env.RIG_BUILD_DATE;
      delete env.RIG_BUILD_SHA;
      delete env.CI_COMMIT_SHA;
      const run = Bun.spawnSync(["bun", outfile], {
        cwd: dir,
        env,
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(run.exitCode).toBe(0);
      expect(run.stdout.toString().trim()).toBe(
        [
          "version: 9.9.9",
          "built: 1970-01-01T00:00:00Z",
          "commit: deadbeef",
        ].join("\n"),
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
