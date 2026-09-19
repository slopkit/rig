/**
 * Single-file `rig` executables for machines that are not NixOS.
 *
 * `bun build --compile --bytecode --format=esm` copies the host Bun
 * runtime and embeds a JSC bytecode cache so the published CLI skips
 * parse on startup (`--bytecode` defaults to CommonJS, which rejects
 * top-level await). On NixOS that runtime is patchelf'd onto a
 * /nix/store glibc loader, so the output only starts there. Cross-compile
 * with `--target` embeds the official Bun for that platform, then we
 * rewrite any leftover Nix PT_INTERP to the FHS path.
 */
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { resolveBuildInfo } from "./release-version.ts";

export const LINUX_FHS_X64_INTERPRETER = "/lib64/ld-linux-x86-64.so.2";
export const LINUX_FHS_ARM64_INTERPRETER = "/lib/ld-linux-aarch64.so.1";

export type RigCompileId = "linux-x64" | "linux-arm64" | "darwin-arm64" | "darwin-x64";

export type RigCompileTarget = {
  bunTarget: string;
  file: string;
  fhsInterpreter?: string;
};

export const RIG_COMPILE_TARGETS: Record<RigCompileId, RigCompileTarget> = {
  "linux-x64": {
    bunTarget: "bun-linux-x64-baseline",
    file: "rig-linux-x64",
    fhsInterpreter: LINUX_FHS_X64_INTERPRETER,
  },
  "linux-arm64": {
    bunTarget: "bun-linux-arm64",
    file: "rig-linux-arm64",
    fhsInterpreter: LINUX_FHS_ARM64_INTERPRETER,
  },
  "darwin-arm64": {
    bunTarget: "bun-darwin-arm64",
    file: "rig-darwin-arm64",
  },
  "darwin-x64": {
    bunTarget: "bun-darwin-x64-baseline",
    file: "rig-darwin-x64",
  },
};

export const DEFAULT_RIG_COMPILE_IDS: RigCompileId[] = [
  "linux-x64",
  "linux-arm64",
  "darwin-arm64",
  "darwin-x64",
];

export function analyticsCollectorArtifactName(id: RigCompileId): string {
  return `rig-analytics-collector-${id}`;
}

export function analyticsCollectorRuntimeName(id: RigCompileId): string {
  return `${analyticsCollectorArtifactName(id)}.runtime`;
}

const PT_INTERP = 3;

export function linuxProgramInterpreter(path: string): string | null {
  const buf = readFileSync(path);
  const loc = findPtInterp(buf);
  if (!loc) return null;
  return buf.subarray(loc.fileOff, loc.fileOff + loc.filesz).toString("utf8").replace(/\0+$/, "");
}

function findPtInterp(buf: Buffer): {
  phdrOff: number;
  fileOff: number;
  filesz: number;
  little: boolean;
} | null {
  if (buf.length < 64 || buf[0] !== 0x7f || buf[1] !== 0x45 || buf[2] !== 0x4c || buf[3] !== 0x46) {
    return null;
  }
  if (buf[4] !== 2) return null;
  const little = buf[5] === 1;
  const u16 = (off: number) => (little ? buf.readUInt16LE(off) : buf.readUInt16BE(off));
  const u32 = (off: number) => (little ? buf.readUInt32LE(off) : buf.readUInt32BE(off));
  const u64 = (off: number) => Number(little ? buf.readBigUInt64LE(off) : buf.readBigUInt64BE(off));
  const phoff = u64(32);
  const phentsize = u16(54);
  const phnum = u16(56);
  for (let i = 0; i < phnum; i++) {
    const off = phoff + i * phentsize;
    if (u32(off) !== PT_INTERP) continue;
    return { phdrOff: off, fileOff: u64(off + 8), filesz: u64(off + 32), little };
  }
  return null;
}

function fhsInterpreterFor(interp: string): string | null {
  const base = interp.split("/").pop() ?? "";
  if (base === "ld-linux-x86-64.so.2") return LINUX_FHS_X64_INTERPRETER;
  if (base === "ld-linux-aarch64.so.1") return LINUX_FHS_ARM64_INTERPRETER;
  return null;
}

export function rewriteLinuxInterpreterToFhs(path: string): string | null {
  const buf = Buffer.from(readFileSync(path));
  const loc = findPtInterp(buf);
  if (!loc) return null;
  const current = buf.subarray(loc.fileOff, loc.fileOff + loc.filesz).toString("utf8").replace(/\0+$/, "");
  if (!current.includes("/nix/store") && !current.includes("/gnu/store")) {
    return current;
  }
  const next = fhsInterpreterFor(current);
  if (!next) {
    throw new Error(`${path}: cannot map Nix interpreter ${current} to an FHS path`);
  }
  const bytes = Buffer.from(`${next}\0`, "utf8");
  if (bytes.length > loc.filesz) {
    throw new Error(`${path}: FHS interpreter is longer than the existing PT_INTERP`);
  }
  buf.fill(0, loc.fileOff, loc.fileOff + loc.filesz);
  bytes.copy(buf, loc.fileOff);
  if (loc.little) {
    buf.writeBigUInt64LE(BigInt(bytes.length), loc.phdrOff + 32);
    buf.writeBigUInt64LE(BigInt(bytes.length), loc.phdrOff + 40);
  } else {
    buf.writeBigUInt64BE(BigInt(bytes.length), loc.phdrOff + 32);
    buf.writeBigUInt64BE(BigInt(bytes.length), loc.phdrOff + 40);
  }
  chmodSync(path, 0o755);
  writeFileSync(path, buf);
  return next;
}

export function validateAnalyticsCollectorArtifact(
  path: string,
  id: RigCompileId,
  interpreter = linuxProgramInterpreter,
): void {
  const magic = readFileSync(path).subarray(0, 4);
  if (id.startsWith("linux-")) {
    if (magic[0] !== 0x7f || magic[1] !== 0x45 || magic[2] !== 0x4c || magic[3] !== 0x46) {
      throw new Error(`${path}: analytics collector is not an ELF executable`);
    }
    const actual = interpreter(path);
    const expected = RIG_COMPILE_TARGETS[id].fhsInterpreter;
    if (actual?.includes("/nix/store") || actual?.includes("/gnu/store")) {
      throw new Error(`${path}: Nix/Guix interpreter ${actual}`);
    }
    if (actual !== expected) {
      throw new Error(`${path}: analytics collector interpreter is ${actual}, expected ${expected}`);
    }
  } else if (
    !(
      (magic[0] === 0xcf && magic[1] === 0xfa && magic[2] === 0xed && magic[3] === 0xfe) ||
      (magic[0] === 0xfe && magic[1] === 0xed && magic[2] === 0xfa && magic[3] === 0xcf) ||
      (magic[0] === 0xca && magic[1] === 0xfe && magic[2] === 0xba && magic[3] === 0xbe)
    )
  ) {
    throw new Error(`${path}: analytics collector is not a Mach-O executable`);
  }
}

function analyticsCollectorPackageBaseUrl(): string {
  const host = process.env.RIG_GITLAB_HOST ?? "gitlab.techtailors.net";
  const project = process.env.RIG_ANALYTICS_COLLECTOR_PROJECT ?? "slopkit%2Fanalytics";
  const version = process.env.RIG_ANALYTICS_COLLECTOR_VERSION ?? "latest";
  return `https://${host}/api/v4/projects/${project}/packages/generic/collector/${version}`;
}

export function analyticsCollectorDownloadUrl(
  id: RigCompileId,
  baseUrl = process.env.RIG_ANALYTICS_COLLECTOR_URL ??
    analyticsCollectorPackageBaseUrl(),
): string {
  return `${baseUrl.replace(/\/$/, "")}/${analyticsCollectorArtifactName(id)}`;
}

export function analyticsCollectorRuntimeDownloadUrl(
  id: RigCompileId,
  baseUrl = process.env.RIG_ANALYTICS_COLLECTOR_URL ??
    analyticsCollectorPackageBaseUrl(),
): string {
  return `${baseUrl.replace(/\/$/, "")}/${analyticsCollectorRuntimeName(id)}.tar.gz`;
}

async function downloadToFile(
  url: string,
  dest: string,
  label: string,
  fetcher?: typeof fetch,
): Promise<void> {
  console.error(`download ${label} ← ${url}`);
  if (fetcher) {
    const response = await fetcher(url);
    if (!response.ok) {
      throw new Error(`download ${label} failed: ${response.status} ${response.statusText}`);
    }
    await Bun.write(dest, response);
    return;
  }
  // Bun.fetch of the ~85MiB collector hangs on the Nix GitLab runner.
  // curl streams to disk with retries and a hard timeout.
  const result = Bun.spawnSync(
    [
      "curl",
      "--fail",
      "--show-error",
      "--location",
      "--retry",
      "5",
      "--retry-delay",
      "2",
      "--retry-all-errors",
      "--max-time",
      "180",
      "--output",
      dest,
      url,
    ],
    { stdout: "inherit", stderr: "inherit" },
  );
  if (result.exitCode !== 0) {
    throw new Error(`download ${label} failed: curl exit ${result.exitCode}`);
  }
}

export async function downloadAnalyticsCollectorArtifacts(
  outDir: string,
  ids: RigCompileId[] = DEFAULT_RIG_COMPILE_IDS,
  fetcher?: typeof fetch,
): Promise<string[]> {
  mkdirSync(outDir, { recursive: true });
  const downloaded: string[] = [];
  for (const id of ids) {
    const name = analyticsCollectorArtifactName(id);
    const destination = join(outDir, name);
    await downloadToFile(analyticsCollectorDownloadUrl(id), destination, name, fetcher);
    validateAnalyticsCollectorArtifact(destination, id);
    chmodSync(destination, 0o755);

    const archiveName = `${analyticsCollectorRuntimeName(id)}.tar.gz`;
    const archive = join(outDir, archiveName);
    const runtime = join(outDir, analyticsCollectorRuntimeName(id));
    await downloadToFile(analyticsCollectorRuntimeDownloadUrl(id), archive, archiveName, fetcher);
    mkdirSync(runtime, { recursive: true });
    const extracted = Bun.spawnSync(["tar", "-xzf", archive, "-C", runtime]);
    if (extracted.exitCode !== 0) {
      throw new Error(`unpack ${archive} failed:\n${extracted.stderr}`);
    }
    downloaded.push(destination);
  }
  return downloaded;
}

export function rigCompileBunArgv(opts: {
  outfile: string;
  bunTarget?: string;
  version: string;
  date: string;
  sha: string;
  entry?: string;
}): string[] {
  return [
    "bun",
    "build",
    "--compile",
    "--bytecode",
    "--format=esm",
    ...(opts.bunTarget ? [`--target=${opts.bunTarget}`] : []),
    `--outfile=${opts.outfile}`,
    `--define`,
    `process.env.RIG_RELEASE_VERSION=${JSON.stringify(opts.version)}`,
    `--define`,
    `process.env.RIG_BUILD_DATE=${JSON.stringify(opts.date)}`,
    `--define`,
    `process.env.RIG_BUILD_SHA=${JSON.stringify(opts.sha)}`,
    opts.entry ?? "./rig/src/index.ts",
  ];
}

export function compileRigTarget(
  id: RigCompileId,
  outDir: string,
  cwd = join(import.meta.dir, "../../.."),
): string {
  const spec = RIG_COMPILE_TARGETS[id];
  mkdirSync(outDir, { recursive: true });
  const outfile = join(outDir, spec.file);
  console.error(`compile ${id} → ${outfile}`);
  const bunModules = join(cwd, "node_modules/.bun/node_modules");
  const nodePath = [bunModules, process.env.NODE_PATH].filter(Boolean).join(":");
  const build = resolveBuildInfo(cwd);
  const result = Bun.spawnSync(
    rigCompileBunArgv({
      outfile,
      bunTarget: spec.bunTarget,
      version: build.version,
      date: build.date,
      sha: build.sha,
    }),
    {
      cwd,
      stdout: "pipe",
      stderr: "pipe",
      env: { ...process.env, NODE_PATH: nodePath },
    },
  );
  if (result.exitCode !== 0) {
    throw new Error(
      `compile ${id} failed:\n${result.stdout}${result.stderr}`,
    );
  }
  chmodSync(outfile, 0o755);
  if (spec.fhsInterpreter) {
    rewriteLinuxInterpreterToFhs(outfile);
    const interp = linuxProgramInterpreter(outfile);
    if (interp?.includes("/nix/store") || interp?.includes("/gnu/store")) {
      throw new Error(`${outfile} still requests Nix/Guix interpreter ${interp}`);
    }
  }
  return outfile;
}

export function compileRig(opts: {
  outDir: string;
  targets?: RigCompileId[];
  cwd?: string;
}): string[] {
  const ids = opts.targets ?? DEFAULT_RIG_COMPILE_IDS;
  return ids.map((id) => compileRigTarget(id, opts.outDir, opts.cwd));
}
