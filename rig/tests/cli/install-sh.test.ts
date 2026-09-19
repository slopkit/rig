import { describe, expect, test } from "bun:test";
import { mkdirSync, writeFileSync, existsSync } from "node:fs";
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

  test.each([
    ["Darwin", "arm64"],
    ["Darwin", "x86_64"],
    ["Linux", "riscv64"],
  ] as const)("has no portable Nix for %s %s", (os, arch) => {
    const got = nixUrl(os, arch);
    expect(got.status).not.toBe(0);
    expect(got.file).toBe("");
    expect(got.err).toContain("no portable Nix");
  });
});

describe("install.sh Linux executable magic", () => {
  test.each(["7f454c46", "23212f62", "23212f73"])(
    "accepts linux exec magic %s (ELF or shebang)",
    (magic) => {
      expect(sourced('rig_linux_exec_ok "$2"', [magic]).status).toBe(0);
    },
  );

  test("rejects non-ELF non-shebang magic cafebabe", () => {
    expect(sourced('rig_linux_exec_ok "$2"', ["cafebabe"]).status).not.toBe(0);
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

describe("install.sh analytics collector sidecar", () => {
  test("installs the sidecar as rig-analytics-collector next to rig", async () => {
    const src = await Bun.file(INSTALL).text();
    expect(src).toContain('collector_dest="${dir}/rig-analytics-collector"');
    expect(src).not.toContain('collector_dest="${dir}/${COLLECTOR_FILE}"');
    expect(src).toContain('rig_wrap_fhs_if_needed "$collector_dest"');
    expect(src).toContain(".fhs.runtime");
    expect(src).toContain("${real}.runtime:${dest}.runtime");
  });
});

describe("install.sh NixOS FHS wrap", () => {
  test("looks up the glibc loader name for this arch", () => {
    const { file, status } = sourced('rig_glibc_ldso || true; echo ---; type rig_wrap_fhs_if_needed', []);
    expect(status).toBe(0);
    expect(file).toContain("rig_wrap_fhs_if_needed");
  });

  test("does not mutate /lib64 or install host packages", async () => {
    const src = await Bun.file(INSTALL).text();
    expect(src).not.toContain("mkdir -p /lib64");
    expect(src).not.toContain("/etc/profile.d");
    expect(src).not.toContain("nixpkgs#");
    expect(src).not.toContain("nix build");
    expect(src).not.toContain("nix profile");
    expect(src).toContain("nix-portable");
    expect(src).toContain("#!/usr/bin/env bash\nexport RIG_CLI_WRAPPER");
    expect(src).toContain("libstdc++.so.6");
  });

  test("skips wrap when the host is not NixOS", () => {
    const dir = join(tmpdir(), `rig-fhs-wrap-${process.pid}-${Date.now()}`);
    mkdirSync(dir, { recursive: true });
    const dest = join(dir, "rig");
    writeFileSync(dest, "#!/bin/sh\necho not-nixos\n", { mode: 0o755 });
    const run = sourced(
      'rig_wrap_fhs_if_needed "$2"; if [ -e "$2.fhs" ]; then echo WRAPPED; else echo SKIPPED; fi',
      [dest],
    );
    expect(run.status).toBe(0);
    expect(run.file).toContain("SKIPPED");
  });
});

describe("install.sh nix-portable bwrap", () => {
  test("links nix-portable bwrap when bwrap is missing", () => {
    const home = join(tmpdir(), `rig-bwrap-link-${process.pid}-${Date.now()}`);
    mkdirSync(join(home, "bin"), { recursive: true });
    const nix = join(home, "bin", "nix");
    writeFileSync(
      nix,
      `#!/bin/sh
mkdir -p "$HOME/.nix-portable/bin"
printf '#!/bin/sh\\n' > "$HOME/.nix-portable/bin/bwrap"
chmod 0755 "$HOME/.nix-portable/bin/bwrap"
`,
      { mode: 0o755 },
    );
    const dest = join(home, "local", "bwrap");
    const pathWithoutBwrap = [join(home, "bin")]
      .concat(
        (process.env.PATH ?? "")
          .split(":")
          .filter((dir) => dir.length > 0 && !existsSync(join(dir, "bwrap"))),
      )
      .join(":");
    const run = Bun.spawnSync(
      [
        "bash",
        "-c",
        `export HOME="$2" PATH="$3" NP_LOCATION="$2"
hash -r
RIG_INSTALL_SOURCED=1 source "$1"
rig_link_nix_portable_bwrap "$4" "$5"`,
        "_",
        INSTALL,
        home,
        pathWithoutBwrap,
        nix,
        dest,
      ],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(`${run.stderr}${run.stdout}`).not.toContain("command not found");
    expect(run.exitCode).toBe(0);
    expect(`${run.stdout}`).toContain("nix-portable bwrap");
    expect(existsSync(dest)).toBe(true);
  });

  test("warns when AppArmor restricts unprivileged userns", () => {
    const flag = join(tmpdir(), `rig-apparmor-${process.pid}`);
    writeFileSync(flag, "1\n");
    const run = sourced('rig_warn_apparmor_bwrap "$2"', [flag]);
    expect(run.status).toBe(0);
    expect(run.file).toContain("AppArmor");
    expect(run.file).toContain("apparmor_restrict_unprivileged_userns=0");
    writeFileSync(flag, "0\n");
    expect(sourced('rig_warn_apparmor_bwrap "$2"', [flag]).file).toBe("");
  });
});
