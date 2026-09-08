import { describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, existsSync, rmSync, lstatSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { materializeAgent } from "../../src/lib/materialize.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("materializeAgent (agent flake)", () => {
  test("builds devops .agent as a store symlink — no Bun copy tree", async () => {
    const parent = mkdtempSync(join(tmpdir(), "kit-mat-"));
    const out = join(parent, "agent-out");
    try {
      const result = await materializeAgent(ROOT, "devops", out);
      expect(result.errors).toEqual([]);
      expect(lstatSync(out).isSymbolicLink()).toBe(true);
      expect(result.storePath.length).toBeGreaterThan(0);
      expect(existsSync(join(out, "AGENTS.md"))).toBe(true);
      expect(existsSync(join(out, "mcp.json"))).toBe(true);
      expect(existsSync(join(out, "sandbox.json"))).toBe(true);
      expect(existsSync(join(out, "skills", "gitlab", "SKILL.md"))).toBe(true);
      expect(
        existsSync(join(out, ".config", "opencode", "skills", "gitlab", "SKILL.md")),
      ).toBe(true);
      expect(
        existsSync(join(out, ".agents", "skills", "gitlab", "SKILL.md")),
      ).toBe(true);
      expect(
        existsSync(join(out, ".claude", "skills", "gitlab", "SKILL.md")),
      ).toBe(true);
      expect(existsSync(join(out, "opencode.json"))).toBe(true);
      expect(existsSync(join(out, ".claude", "settings.json"))).toBe(true);
      expect(
        existsSync(join(out, "harness", "opencode", "opencode-kit-hooks.js")),
      ).toBe(true);
      const agents = readFileSync(join(out, "AGENTS.md"), "utf8");
      expect(agents).toContain("rig:layer:gitlab");
      expect(result.skills).toContain("gitlab");
    } finally {
      rmSync(parent, { recursive: true, force: true });
    }
  }, 120000);
});
