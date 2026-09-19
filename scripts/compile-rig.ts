#!/usr/bin/env bun
/**
 * Compile portable `rig` binaries (Linux glibc + macOS).
 *
 *   bun run compile:rig
 *   bun run ./scripts/compile-rig.ts --out dist --target linux-x64
 */
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import {
  compileRig,
  downloadAnalyticsCollectorArtifacts,
  DEFAULT_RIG_COMPILE_IDS,
  type RigCompileId,
} from "../rig/src/lib/compile-rig.ts";

const ROOT = join(import.meta.dir, "..");

function argValue(flag: string): string | undefined {
  const i = process.argv.indexOf(flag);
  if (i < 0 || i + 1 >= process.argv.length) return undefined;
  return process.argv[i + 1];
}

function argAll(flag: string): string[] {
  const out: string[] = [];
  for (let i = 0; i < process.argv.length; i++) {
    if (process.argv[i] === flag && process.argv[i + 1]) out.push(process.argv[i + 1]!);
  }
  return out;
}

const outDir = argValue("--out") ?? join(ROOT, "dist");
const requested = argAll("--target") as RigCompileId[];
const unknown = requested.filter((id) => !DEFAULT_RIG_COMPILE_IDS.includes(id));
if (unknown.length > 0) {
  console.error(`unknown --target: ${unknown.join(", ")}`);
  process.exit(2);
}

mkdirSync(outDir, { recursive: true });
const collectorPaths = await downloadAnalyticsCollectorArtifacts(outDir, requested.length > 0 ? requested : undefined);
const paths = compileRig({
  outDir,
  targets: requested.length > 0 ? requested : undefined,
  cwd: ROOT,
});
for (const path of [...paths, ...collectorPaths]) console.log(path);
