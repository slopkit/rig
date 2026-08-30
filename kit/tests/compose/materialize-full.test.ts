import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, rmSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { materializeAgent } from "../../src/lib/materialize.ts";

const ROOT = join(tmpdir(), `kit-mat-full-${process.pid}`);

describe("full materialization", () => {
  beforeEach(() => {
    rmSync(ROOT, { recursive: true, force: true });
    mkdirSync(join(ROOT, "layers", "base"), { recursive: true });
    mkdirSync(join(ROOT, "layers", "gitlab"), { recursive: true });
    writeFileSync(join(ROOT, "layers", "base", "AGENTS.md"), "base rules\n");
    writeFileSync(
      join(ROOT, "layers", "base", "default.nix"),
      `
      agent.layers.base = {
        files."AGENTS.md" = { source = ./AGENTS.md; mergeable = true; };
        sandbox.fs.writeAllow = [ "/workspace" ];
      };
    `,
    );
    writeFileSync(join(ROOT, "layers", "gitlab", "AGENTS.md"), "gitlab rules\n");
    writeFileSync(join(ROOT, "layers", "gitlab", "SKILL.md"), "---\ndescription: GitLab\n---\n");
    writeFileSync(
      join(ROOT, "layers", "gitlab", "secretspec.toml"),
      "[secrets]\nGITLAB_TOKEN = { description = \"token\" }\n",
    );
    writeFileSync(
      join(ROOT, "layers", "gitlab", "default.nix"),
      `
      agent.layers.gitlab = {
        skills = [ { name = "gitlab"; path = ./SKILL.md; } ];
        mcp.gitlab = {
          command = "npx";
          args = [ "-y" "@modelcontextprotocol/server-gitlab" ];
          secretsScope = "gitlab";
        };
        secretspec = ./secretspec.toml;
        files."AGENTS.md" = { source = ./AGENTS.md; mergeable = true; };
        sandbox = {
          network.allow = [ { domain = "gitlab.com"; } ];
          fs.writeAllow = [ "/tmp/kit" ];
        };
      };
    `,
    );
  });

  afterEach(() => {
    rmSync(ROOT, { recursive: true, force: true });
  });

  test("writes skills, mcp.json, secretspec, sandbox.enforce", async () => {
    const out = join(ROOT, ".agent");
    const result = await materializeAgent(ROOT, ["base", "gitlab"], out);
    expect(result.errors).toEqual([]);
    expect(result.skills).toContain("gitlab");
    expect(result.mcpServers).toContain("gitlab");
    expect(existsSync(join(out, "AGENTS.md"))).toBe(true);
    expect(existsSync(join(out, "sandbox.json"))).toBe(true);
    expect(existsSync(join(out, "sandbox.enforce.json"))).toBe(true);
    expect(existsSync(join(out, "stack.json"))).toBe(true);
    expect(existsSync(join(out, "mcp.json"))).toBe(true);
    expect(existsSync(join(out, "secretspec.toml"))).toBe(true);
    expect(existsSync(join(out, "skills", "gitlab", "SKILL.md"))).toBe(true);
    const mcp = JSON.parse(readFileSync(join(out, "mcp.json"), "utf8")) as {
      mcpServers: Record<string, { command: string }>;
    };
    expect(mcp.mcpServers.gitlab.command).toBe("npx");
    const secret = readFileSync(join(out, "secretspec.toml"), "utf8");
    expect(secret).toContain("extends");
    expect(secret).toContain("layers/gitlab");
    const enforce = JSON.parse(readFileSync(join(out, "sandbox.enforce.json"), "utf8")) as {
      mode: string;
      policy: { networkAllow: { domain: string }[] };
    };
    expect(enforce.mode).toBe("default-deny");
    expect(enforce.policy.networkAllow.map((n) => n.domain)).toContain("gitlab.com");
  });

  test("writes skill-ref.json for GitHub skills", async () => {
    writeFileSync(
      join(ROOT, "layers", "gitlab", "default.nix"),
      `
      agent.layers.gitlab = {
        skills = [
          { name = "find-skills"; repo = "vercel-labs/skills"; skill = "find-skills"; }
        ];
      };
    `,
    );
    const out = join(ROOT, ".agent");
    const result = await materializeAgent(ROOT, ["gitlab"], out);
    expect(result.errors).toEqual([]);
    const ref = JSON.parse(
      readFileSync(join(out, "skills", "find-skills", "skill-ref.json"), "utf8"),
    ) as { repo: string; skill: string };
    expect(ref.repo).toBe("vercel-labs/skills");
    expect(ref.skill).toBe("find-skills");
  });
});
