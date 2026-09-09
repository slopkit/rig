import { describe, expect, test } from "bun:test";
import { chmodSync, copyFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  compileRigTarget,
  DEFAULT_RIG_COMPILE_IDS,
  LINUX_FHS_X64_INTERPRETER,
  linuxProgramInterpreter,
  rewriteLinuxInterpreterToFhs,
  rigCompileBunArgv,
} from "../../src/lib/compile-rig.ts";

const ROOT = join(import.meta.dir, "../../..");
const linuxGnu = process.platform === "linux" && process.arch === "x64";

describe("compiled rig portability", () => {
  test("publishes linux and macOS targets", () => {
    expect(DEFAULT_RIG_COMPILE_IDS).toEqual([
      "linux-x64",
      "linux-arm64",
      "darwin-arm64",
      "darwin-x64",
    ]);
  });

  test("compile embeds bytecode for faster CLI startup", () => {
    const args = rigCompileBunArgv({
      outfile: "/tmp/rig",
      bunTarget: "bun-linux-x64-baseline",
      version: "0.0.0",
      date: "1970-01-01",
      sha: "deadbeef",
    });
    expect(args).toContain("--compile");
    expect(args).toContain("--bytecode");
    expect(args).toContain("--format=esm");
    expect(args).toContain("--target=bun-linux-x64-baseline");
    expect(args).toContain("--outfile=/tmp/rig");
    expect(args).toContain(`process.env.RIG_RELEASE_VERSION=${JSON.stringify("0.0.0")}`);
    expect(args).toContain(`process.env.RIG_BUILD_DATE=${JSON.stringify("1970-01-01")}`);
    expect(args).toContain(`process.env.RIG_BUILD_SHA=${JSON.stringify("deadbeef")}`);
  });

  test.skipIf(!linuxGnu)("rewrites a Nix PT_INTERP to the FHS loader", () => {
    const interp = linuxProgramInterpreter(process.execPath);
    if (!interp?.includes("/nix/store")) return;
    const copy = join(tmpdir(), `bun-interp-${process.pid}-${Date.now()}`);
    copyFileSync(process.execPath, copy);
    chmodSync(copy, 0o755);
    expect(rewriteLinuxInterpreterToFhs(copy)).toBe(LINUX_FHS_X64_INTERPRETER);
    expect(linuxProgramInterpreter(copy)).toBe(LINUX_FHS_X64_INTERPRETER);
  });

  test.skipIf(!linuxGnu)(
    "linux binary uses the FHS dynamic linker, not a Nix store path",
    () => {
      const outDir = join(tmpdir(), `rig-portable-${process.pid}-${Date.now()}`);
      const outfile = compileRigTarget("linux-x64", outDir, ROOT);
      const interp = linuxProgramInterpreter(outfile);
      expect(interp).not.toContain("/nix/store");
      expect(interp).toBe(LINUX_FHS_X64_INTERPRETER);
    },
    180_000,
  );
});
