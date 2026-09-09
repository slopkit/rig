import { describe, expect, test } from "bun:test";
import { mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../../..");
const INSTALL = join(ROOT, "install.sh");

function sourced(expr: string, args: string[]): { file: string; status: number; err: string } {
  const run = Bun.spawnSync(
    ["bash", "-c", `RIG_INSTALL_SOURCED=1 source "$1" && ${expr}`, "_", INSTALL, ...args],
    { stdout: "pipe", stderr: "pipe" },
  );
  return {
    file: `${run.stdout}`.trim(),
    status: run.exitCode ?? 1,
    err: `${run.stderr}`,
  };
}

function artifact(os: string, arch: string): { file: string; status: number; err: string } {
  return sourced('rig_cli_artifact "$2" "$3"', [os, arch]);
}

function nixUrl(os: string, arch: string): { file: string; status: number; err: string } {
  return sourced('rig_nix_download_url "$2" "$3"', [os, arch]);
}

function wantNix(dest: string, path: string): { status: number } {
  return sourced('PATH="$3" rig_want_nix "$2"', [dest, path]);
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

describe("install.sh nix-portable download", () => {
  test("pins DavHau nix-portable for Linux hosts", () => {
    expect(nixUrl("Linux", "x86_64")).toEqual({
      file: "https://github.com/DavHau/nix-portable/releases/download/v012/nix-portable-x86_64",
      status: 0,
      err: "",
    });
    expect(nixUrl("Linux", "amd64").file).toContain("nix-portable-x86_64");
    expect(nixUrl("Linux", "aarch64")).toEqual({
      file: "https://github.com/DavHau/nix-portable/releases/download/v012/nix-portable-aarch64",
      status: 0,
      err: "",
    });
    expect(nixUrl("Linux", "arm64").file).toContain("nix-portable-aarch64");
  });

  test("has no portable Nix for macOS or unknown Linux", () => {
    for (const host of [
      ["Darwin", "arm64"],
      ["Darwin", "x86_64"],
      ["Linux", "riscv64"],
    ] as const) {
      const got = nixUrl(host[0], host[1]);
      expect(got.status).not.toBe(0);
      expect(got.file).toBe("");
      expect(got.err).toContain("no portable Nix");
    }
  });
});

describe("install.sh Linux executable magic", () => {
  test("accepts ELF and shebang (nix-portable is a script)", () => {
    const ok = (magic: string) =>
      sourced('rig_linux_exec_ok "$2"', [magic]);
    expect(ok("7f454c46").status).toBe(0);
    expect(ok("23212f62").status).toBe(0);
    expect(ok("23212f73").status).toBe(0);
    expect(ok("cafebabe").status).not.toBe(0);
  });
});

describe("install.sh skips nix when already present", () => {
  test("skips when nix is on PATH", () => {
    const dir = join(tmpdir(), `rig-nix-path-${process.pid}`);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "nix"), "#!/bin/sh\n", { mode: 0o755 });
    expect(wantNix("/tmp/rig-nix-unused", dir).status).toBe(1);
  });

  test("skips when dest already exists", () => {
    const dest = join(tmpdir(), `rig-nix-dest-${process.pid}`);
    writeFileSync(dest, "existing");
    expect(wantNix(dest, "").status).toBe(1);
  });

  test("wants a download when PATH and dest are empty", () => {
    const dest = join(tmpdir(), `rig-nix-missing-${process.pid}-${Date.now()}`);
    expect(wantNix(dest, "").status).toBe(0);
  });
});
