import { describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, existsSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { materializeAgent } from "../../src/lib/materialize.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("materializeAgent (Nix derivation)", () => {
  test("builds devops .agent via materialize.nix", async () => {
    const out = mkdtempSync(join(tmpdir(), "kit-mat-"));
    try {
      const result = await materializeAgent(ROOT, "devops", out, {
        fetchGithubSkills: false,
      });
      expect(result.errors).toEqual([]);
      expect(result.storePath).toContain("kit-agent-devops");
      expect(existsSync(join(out, "AGENTS.md"))).toBe(true);
      expect(existsSync(join(out, "mcp.json"))).toBe(true);
      expect(existsSync(join(out, "sandbox.json"))).toBe(true);
      expect(existsSync(join(out, "sandbox.enforce.json"))).toBe(true);
      expect(existsSync(join(out, "secretspec.toml"))).toBe(true);
      expect(existsSync(join(out, "skills", "gitlab", "SKILL.md"))).toBe(true);
      const agents = readFileSync(join(out, "AGENTS.md"), "utf8");
      expect(agents).toContain("kit:layer:gitlab");
      expect(agents).toContain("kit:layer:github");
      const sandbox = JSON.parse(readFileSync(join(out, "sandbox.json"), "utf8")) as {
        networkAllow: { domain: string }[];
        fsWriteAllow: string[];
      };
      expect(sandbox.networkAllow.map((n) => n.domain)).toContain("gitlab.com");
      expect(sandbox.fsWriteAllow).toContain("/workspace");
      const mcp = JSON.parse(readFileSync(join(out, "mcp.json"), "utf8")) as {
        mcpServers: Record<string, unknown>;
      };
      expect(mcp.mcpServers.gitlab).toBeTruthy();
      expect(mcp.mcpServers.github).toBeTruthy();
      expect(result.skills).toContain("gitlab");
    } finally {
      rmSync(out, { recursive: true, force: true });
    }
  });
});
