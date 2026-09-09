#!/usr/bin/env bun
/**
 * Bump the shared release version on every product package.json + VERSION.
 *
 *   bun run ./scripts/bump-version.ts patch|minor|major
 */
import { join } from "node:path";
import {
  bumpReleaseVersion,
  type VersionBump,
} from "../rig/src/lib/release-version.ts";

const ROOT = join(import.meta.dir, "..");
const kind = (Bun.argv[2] ?? "patch") as VersionBump;
if (kind !== "major" && kind !== "minor" && kind !== "patch") {
  console.error("usage: bun run ./scripts/bump-version.ts patch|minor|major");
  process.exit(2);
}
const next = bumpReleaseVersion(ROOT, kind);
console.log(next);
