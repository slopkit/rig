/**
 * Materialize composed agent artifacts under .agent/
 * (files, skills, mcp.json, secretspec extends, sandbox policy).
 */
import {
  copyFileSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
  existsSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { mergeFiles, type FileContribution } from "./files.ts";
import { mergeSandbox, emptySandbox, type SandboxPolicy, type NetworkAllow } from "./sandbox.ts";
import {
  parseFilesFromNix,
  parseSandboxFromNix,
  parseSkillsFromNix,
  parseMcpFromNix,
  parseSecretspecFromNix,
} from "./parse.ts";

export type MaterializeResult = {
  outDir: string;
  files: string[];
  sandbox: SandboxPolicy;
  skills: string[];
  mcpServers: string[];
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
  const skillsWritten: string[] = [];
  const mcpMerged: Record<
    string,
    { command: string; args: string[]; env?: Record<string, string>; secretsScope?: string }
  > = {};
  const secretspecExtends: string[] = [];
  const errors: string[] = [];

  mkdirSync(outDir, { recursive: true });
  const skillsRoot = join(outDir, "skills");
  mkdirSync(skillsRoot, { recursive: true });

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
      const srcPath = existsSync(abs) ? abs : join(layerDir, f.path);
      if (!existsSync(srcPath)) continue;
      contributions.push({
        path: f.path,
        content: readFileSync(srcPath, "utf8"),
        layer,
      });
    }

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

    for (const skill of parseSkillsFromNix(nixText)) {
      const destDir = join(skillsRoot, skill.name);
      mkdirSync(destDir, { recursive: true });
      if (skill.path) {
        const src = join(layerDir, skill.path);
        if (!existsSync(src)) {
          errors.push(`skill '${skill.name}' path missing in layer '${layer}': ${skill.path}`);
          continue;
        }
        const destFile = skill.path.endsWith("SKILL.md") || skill.path.endsWith(".md")
          ? join(destDir, "SKILL.md")
          : join(destDir, skill.path);
        mkdirSync(dirname(destFile), { recursive: true });
        copyFileSync(src, destFile);
        skillsWritten.push(skill.name);
      } else if (skill.repo) {
        writeFileSync(
          join(destDir, "skill-ref.json"),
          JSON.stringify(
            { repo: skill.repo, skill: skill.skill ?? null, layer, resolve: "npx skills add" },
            null,
            2,
          ) + "\n",
        );
        skillsWritten.push(skill.name);
      }
    }

    // Convention: SKILL.md in layer dir named after layer if not declared
    const skillMd = join(layerDir, "SKILL.md");
    if (existsSync(skillMd) && !parseSkillsFromNix(nixText).some((s) => s.name === layer)) {
      const hasNamed = parseSkillsFromNix(nixText).length > 0;
      if (!hasNamed) {
        const destDir = join(skillsRoot, layer);
        mkdirSync(destDir, { recursive: true });
        copyFileSync(skillMd, join(destDir, "SKILL.md"));
        skillsWritten.push(layer);
      }
    }

    Object.assign(mcpMerged, parseMcpFromNix(nixText));

    const secretspecRel = parseSecretspecFromNix(nixText);
    if (secretspecRel) {
      const abs = join(layerDir, secretspecRel);
      if (existsSync(abs)) {
        // Prefer path relative to monorepo root for extends readability
        secretspecExtends.push(`../layers/${layer}/${secretspecRel}`);
        // Also copy fragment beside agent for offline use
        const copyDest = join(outDir, "secrets", `${layer}.secretspec.toml`);
        mkdirSync(dirname(copyDest), { recursive: true });
        copyFileSync(abs, copyDest);
      }
    }
  }

  const merged = mergeFiles(contributions, { mergeable: [...mergeable] });
  errors.push(...merged.errors);
  const sandbox = policies.length ? mergeSandbox(policies) : emptySandbox();

  const written: string[] = [];
  for (const [rel, content] of merged.files) {
    const dest = join(outDir, rel);
    mkdirSync(dirname(dest), { recursive: true });
    writeFileSync(dest, content);
    written.push(rel);
  }

  writeFileSync(join(outDir, "sandbox.json"), JSON.stringify(sandbox, null, 2) + "\n");
  // Enforcement stub for nix backend: policy artifact supervisors/backends consume.
  writeFileSync(
    join(outDir, "sandbox.enforce.json"),
    JSON.stringify(
      {
        mode: "default-deny",
        backend: "nix",
        note: "Best-effort host controls; Firecracker enforces via guest net/LSM when VMM is wired.",
        policy: sandbox,
      },
      null,
      2,
    ) + "\n",
  );
  written.push("sandbox.json", "sandbox.enforce.json");

  const mcpServers = Object.keys(mcpMerged);
  writeFileSync(
    join(outDir, "mcp.json"),
    JSON.stringify(
      {
        mcpServers: Object.fromEntries(
          Object.entries(mcpMerged).map(([name, cfg]) => [
            name,
            {
              command: cfg.command,
              args: cfg.args,
              env: cfg.env,
              // secretsScope is kit metadata; clients may ignore
              secretsScope: cfg.secretsScope,
            },
          ]),
        ),
      },
      null,
      2,
    ) + "\n",
  );
  written.push("mcp.json");

  if (secretspecExtends.length) {
    writeFileSync(
      join(outDir, "secretspec.toml"),
      [
        "# Generated by kit compose",
        `extends = [${secretspecExtends.map((p) => JSON.stringify(p)).join(", ")}]`,
        "",
      ].join("\n"),
    );
    written.push("secretspec.toml");
  }

  writeFileSync(
    join(outDir, "stack.json"),
    JSON.stringify(
      {
        stack,
        skills: skillsWritten,
        mcpServers,
        materializedAt: new Date().toISOString(),
      },
      null,
      2,
    ) + "\n",
  );
  written.push("stack.json");

  return {
    outDir,
    files: written,
    sandbox,
    skills: skillsWritten,
    mcpServers,
    errors,
  };
}

export type { NetworkAllow, SandboxPolicy };
