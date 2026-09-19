import { describe, expect, test } from "bun:test";
import { chmodSync, copyFileSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  analyticsCollectorArtifactName,
  analyticsCollectorDownloadUrl,
  analyticsCollectorRuntimeName,
  analyticsCollectorRuntimeDownloadUrl,
  compileRigTarget,
  DEFAULT_RIG_COMPILE_IDS,
  LINUX_FHS_ARM64_INTERPRETER,
  LINUX_FHS_X64_INTERPRETER,
  linuxProgramInterpreter,
  rewriteLinuxInterpreterToFhs,
  rigCompileBunArgv,
  downloadAnalyticsCollectorArtifacts,
  validateAnalyticsCollectorArtifact,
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

  test("resolves each collector artifact and matching download URLs", () => {
    for (const target of DEFAULT_RIG_COMPILE_IDS) {
      expect(analyticsCollectorArtifactName(target)).toBe(
        `rig-analytics-collector-${target}`,
      );
      expect(analyticsCollectorRuntimeName(target)).toBe(
        `rig-analytics-collector-${target}.runtime`,
      );
      expect(analyticsCollectorDownloadUrl(target, "https://fixtures.example/")).toBe(
        `https://fixtures.example/rig-analytics-collector-${target}`,
      );
      expect(analyticsCollectorRuntimeDownloadUrl(target, "https://fixtures.example/")).toBe(
        `https://fixtures.example/rig-analytics-collector-${target}.runtime.tar.gz`,
      );
    }
  });

  test("defaults collector downloads to the analytics collector package", () => {
    const original = process.env.RIG_ANALYTICS_COLLECTOR_URL;
    delete process.env.RIG_ANALYTICS_COLLECTOR_URL;
    try {
      expect(analyticsCollectorDownloadUrl("linux-x64")).toBe(
        "https://gitlab.techtailors.net/api/v4/projects/slopkit%2Fanalytics/packages/generic/collector/latest/rig-analytics-collector-linux-x64",
      );
      expect(analyticsCollectorRuntimeDownloadUrl("linux-x64")).toBe(
        "https://gitlab.techtailors.net/api/v4/projects/slopkit%2Fanalytics/packages/generic/collector/latest/rig-analytics-collector-linux-x64.runtime.tar.gz",
      );
    } finally {
      if (original === undefined) delete process.env.RIG_ANALYTICS_COLLECTOR_URL;
      else process.env.RIG_ANALYTICS_COLLECTOR_URL = original;
    }
  });

  test("validates collector magic and FHS interpreter for every target", () => {
    for (const target of ["linux-x64", "linux-arm64"] as const) {
      const fixture = join(tmpdir(), `${analyticsCollectorArtifactName(target)}-${Date.now()}`);
      copyFileSync(process.execPath, fixture);
      validateAnalyticsCollectorArtifact(fixture, target, () =>
        target === "linux-x64" ? LINUX_FHS_X64_INTERPRETER : LINUX_FHS_ARM64_INTERPRETER,
      );
      expect(() =>
        validateAnalyticsCollectorArtifact(
          fixture,
          target,
          () => "/nix/store/glibc/lib/ld-linux-x86-64.so.2",
        ),
      ).toThrow(/Nix\/Guix interpreter/);
    }

    for (const target of ["darwin-arm64", "darwin-x64"] as const) {
      const fixture = join(tmpdir(), `${analyticsCollectorArtifactName(target)}-${Date.now()}`);
      writeFileSync(fixture, Buffer.from([0xcf, 0xfa, 0xed, 0xfe]));
      expect(() => validateAnalyticsCollectorArtifact(fixture, target)).not.toThrow();
    }
  });

  test("downloads and extracts a collector runtime beside its executable", async () => {
    const outDir = mkdtempSync(join(tmpdir(), "rig-collector-"));
    const archiveDir = mkdtempSync(join(tmpdir(), "rig-runtime-"));
    writeFileSync(join(archiveDir, "native.node"), "fixture");
    const archive = join(outDir, "runtime.tar.gz");
    const tar = Bun.spawnSync(["tar", "-czf", archive, "-C", archiveDir, "native.node"]);
    expect(tar.exitCode).toBe(0);

    const fixture = Buffer.from([0xcf, 0xfa, 0xed, 0xfe]);
    const fetcher = async (url: string) =>
      url.endsWith(".tar.gz")
        ? new Response(readFileSync(archive))
        : new Response(fixture);
    await downloadAnalyticsCollectorArtifacts(outDir, ["darwin-x64"], fetcher);

    expect(existsSync(join(outDir, "rig-analytics-collector-darwin-x64"))).toBe(true);
    expect(
      existsSync(join(outDir, "rig-analytics-collector-darwin-x64.runtime", "native.node")),
    ).toBe(true);
  });

  test("fails when a collector target is not published", async () => {
    const outDir = mkdtempSync(join(tmpdir(), "rig-collector-skip-"));
    const fetcher = async () => new Response("missing", { status: 404 });
    await expect(
      downloadAnalyticsCollectorArtifacts(outDir, ["linux-arm64"], fetcher),
    ).rejects.toThrow(/download rig-analytics-collector-linux-arm64 failed: 404/);
  });

  test("selects the collector matching each installer host", () => {
    const installer = join(ROOT, "install.sh");
    const command = [
      "set -e",
      `source ${JSON.stringify(installer)}`,
      'test "$(rig_cli_artifact Linux x86_64)" = rig-linux-x64',
      'test "$(rig_cli_artifact Linux aarch64)" = rig-linux-arm64',
      'test "$(rig_cli_artifact Darwin arm64)" = rig-darwin-arm64',
      'test "$(rig_cli_artifact Darwin x86_64)" = rig-darwin-x64',
    ].join("; ");
    const result = Bun.spawnSync(["bash", "-c", command], { env: { ...process.env, RIG_INSTALL_SOURCED: "1" } });
    expect(result.exitCode).toBe(0);
  });

  test("uses the rig versioned package for collector installation", () => {
    const installer = readFileSync(join(ROOT, "install.sh"), "utf8");
    expect(installer).toContain('download_package_file "$file" "$dest"');
    expect(installer).toContain(
      'download_collector_file "$COLLECTOR_FILE" "$collector_dest"',
    );
    expect(installer).toContain(
      'packages/generic/rig/${VERSION}/${file}',
    );
    expect(installer).toContain("RIG_ANALYTICS_COLLECTOR_URL");
  });

  test("publish-cli fails when any platform artifact is missing", () => {
    const ci = readFileSync(join(ROOT, ".gitlab-ci.yml"), "utf8");
    expect(ci).toContain("ERROR: missing ${bin} — publish-cli must upload every platform");
    expect(ci).not.toContain("skipping missing");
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
