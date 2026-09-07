// Flue module support used by the loader hooks (main thread side).
//
// `@flue/vite` gives Flue apps two things plain Node does not: TypeScript
// sources and `SKILL.md` imports. The session service loads agent modules with
// bare Node, so those two capabilities are provided here instead — skill
// packaging comes from `@flue/runtime/internal` so the packaged shape cannot
// drift from the Vite plugin's.
import { readdir, readFile } from "node:fs/promises";
import { basename, dirname, join, relative, sep } from "node:path";
import {
  buildPackagedSkill,
  createSkillReference,
  parseSkillMarkdown,
} from "@flue/runtime/internal";

// Mirrors @flue/vite's packaging policy: generated/metadata directories are
// skipped, credentials refuse to package.
const EXCLUDED_DIRECTORIES = new Set([
  ".cache",
  ".git",
  ".turbo",
  ".wrangler",
  "dist",
  "node_modules",
]);
const SENSITIVE_DIRECTORIES = new Set([".aws", ".gnupg", ".ssh"]);
const EXCLUDED_FILES = new Set([
  ".ds_store",
  ".netrc",
  ".npmrc",
  ".pypirc",
  "_netrc",
  "credentials.json",
]);
const SENSITIVE_FILE_PATTERNS = [
  /\.key$/i,
  /\.pem$/i,
  /\.p12$/i,
  /\.pfx$/i,
  /^secrets?(?:\.|$)/i,
];

/** The skill reference a `SKILL.md` import resolves to. */
export async function loadSkill(skillPath) {
  const directory = dirname(skillPath);
  const parsed = parseSkillMarkdown(await readFile(skillPath, "utf8"), {
    directoryName: basename(directory),
    path: skillPath,
  });
  const files = [];
  for (const filePath of await collectSkillFiles(directory, directory)) {
    files.push({
      path: relative(directory, filePath).split(sep).join("/"),
      content: new Uint8Array(await readFile(filePath)),
    });
  }
  return createSkillReference(
    buildPackagedSkill({
      name: parsed.name,
      description: parsed.description,
      files,
    }),
  );
}

async function collectSkillFiles(directory, skillRoot) {
  const files = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const absolutePath = join(directory, entry.name);
    if (entry.isDirectory()) {
      if (EXCLUDED_DIRECTORIES.has(entry.name)) continue;
      if (SENSITIVE_DIRECTORIES.has(entry.name.toLowerCase())) {
        throw new Error(
          `skill directory "${skillRoot}" contains sensitive directory "${entry.name}"`,
        );
      }
      files.push(...(await collectSkillFiles(absolutePath, skillRoot)));
      continue;
    }
    if (!entry.isFile()) continue;
    if (isSensitiveFile(entry.name)) {
      throw new Error(
        `skill directory "${skillRoot}" contains sensitive file "${entry.name}"`,
      );
    }
    if (isExcludedFile(entry.name)) continue;
    files.push(absolutePath);
  }
  return files.sort();
}

function isSensitiveFile(filename) {
  const lower = filename.toLowerCase();
  return (
    EXCLUDED_FILES.has(lower) ||
    lower === ".env" ||
    lower.startsWith(".env.") ||
    lower === ".dev.vars" ||
    lower.startsWith(".dev.vars.") ||
    SENSITIVE_FILE_PATTERNS.some((pattern) => pattern.test(filename))
  );
}

function isExcludedFile(filename) {
  const lower = filename.toLowerCase();
  return (
    lower === ".ds_store" ||
    lower.endsWith("~") ||
    lower.endsWith(".swp") ||
    lower.endsWith(".swo")
  );
}
