import { describe, expect, test } from "bun:test";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../../..");
const INSTALL = join(ROOT, "install.sh");

function artifact(os: string, arch: string): { file: string; status: number; err: string } {
  const run = Bun.spawnSync(
    [
      "bash",
      "-c",
      'RIG_INSTALL_SOURCED=1 source "$1" && rig_cli_artifact "$2" "$3"',
      "_",
      INSTALL,
      os,
      arch,
    ],
    { stdout: "pipe", stderr: "pipe" },
  );
  return {
    file: `${run.stdout}`.trim(),
    status: run.exitCode ?? 1,
    err: `${run.stderr}`,
  };
}

describe("install.sh artifact picker", () => {
  test("picks the published binary for each supported host", () => {
    expect(artifact("Linux", "x86_64")).toEqual({
      file: "rig-linux-x64",
      status: 0,
      err: "",
    });
    expect(artifact("Linux", "amd64")).toEqual({
      file: "rig-linux-x64",
      status: 0,
      err: "",
    });
    expect(artifact("Linux", "aarch64")).toEqual({
      file: "rig-linux-arm64",
      status: 0,
      err: "",
    });
    expect(artifact("Linux", "arm64")).toEqual({
      file: "rig-linux-arm64",
      status: 0,
      err: "",
    });
    expect(artifact("Darwin", "arm64")).toEqual({
      file: "rig-darwin-arm64",
      status: 0,
      err: "",
    });
    expect(artifact("Darwin", "aarch64")).toEqual({
      file: "rig-darwin-arm64",
      status: 0,
      err: "",
    });
    expect(artifact("Darwin", "x86_64")).toEqual({
      file: "rig-darwin-x64",
      status: 0,
      err: "",
    });
  });

  test("rejects unsupported hosts", () => {
    expect(artifact("Linux", "riscv64").status).not.toBe(0);
    expect(artifact("Darwin", "powerpc").status).not.toBe(0);
    expect(artifact("Windows_NT", "x86_64").status).not.toBe(0);
  });
});
