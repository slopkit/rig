/**
 * Materialize composed agent artifacts under .agent/ (files + sandbox policy).
 */
import { mkdirSync, readFileSync, writeFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { mergeFiles, type FileContribution } from "./files.ts";
import { mergeSandbox, emptySandbox, type SandboxPolicy, type NetworkAllow } from "./sandbox.ts";
import { parseFilesFromNix, parseSandboxFromNix } from "./parse.ts";

export type MaterializeResult = {
  outDir: string;
  files: string[];
  sandbox: SandboxPolicy;
  errors: string[];
};

export async function materializeAgent(
  root: string,
  stack: string[],
  outDir: string,
): Promise<MaterializeResult> {
  const contributions: FileContribution[] = [];
  const mergeable = new Set<string>(["AGENTS.md"]);
  const policies: SandboxPolicy[] = [];

  for (const layer of stack) {
    const layerDir = join(root, "layers", layer);
    const nixPath = join(layerDir, "default.nix");
    let nixText = "";
    if (existsSync(nixPath)) {
      nixText = readFileSync(nixPath, "utf8");
    }

    const declared = parseFilesFromNix(nixText);
    for (const f of declared) {
      if (f.mergeable) mergeable.add(f.path);
      const abs = join(layerDir, f.source);
      if (!existsSync(abs)) {
        // Fall back to path as-is under layer (source often ./AGENTS.md)
        const alt = join(layerDir, f.path);
        if (!existsSync(alt)) continue;
        contributions.push({
          path: f.path,
          content: readFileSync(alt, "utf8"),
          layer,
        });
        continue;
      }
      contributions.push({
        path: f.path,
        content: readFileSync(abs, "utf8"),
        layer,
      });
    }

    // Convention: AGENTS.md in layer dir is mergeable even if not declared.
    const agentsMd = join(layerDir, "AGENTS.md");
    if (existsSync(agentsMd) && !declared.some((d) => d.path === "AGENTS.md")) {
      mergeable.add("AGENTS.md");
      contributions.push({
        path: "AGENTS.md",
        content: readFileSync(agentsMd, "utf8"),
        layer,
      });
    }

    policies.push(parseSandboxFromNix(nixText));
  }

  const merged = mergeFiles(contributions, { mergeable: [...mergeable] });
  const sandbox = policies.length ? mergeSandbox(policies) : emptySandbox();

  mkdirSync(outDir, { recursive: true });
  const written: string[] = [];
  for (const [rel, content] of merged.files) {
    const dest = join(outDir, rel);
    mkdirSync(dirname(dest), { recursive: true });
    writeFileSync(dest, content);
    written.push(rel);
  }
  writeFileSync(join(outDir, "sandbox.json"), JSON.stringify(sandbox, null, 2) + "\n");
  writeFileSync(
    join(outDir, "stack.json"),
    JSON.stringify({ stack, materializedAt: new Date().toISOString() }, null, 2) + "\n",
  );
  written.push("sandbox.json", "stack.json");

  return {
    outDir,
    files: written,
    sandbox,
    errors: merged.errors,
  };
}

// re-export for callers that type network allows
export type { NetworkAllow, SandboxPolicy };
