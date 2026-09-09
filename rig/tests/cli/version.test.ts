import { describe, expect, test } from "bun:test";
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
