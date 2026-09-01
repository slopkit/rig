import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import { evalAgent, evalLayer, evalCatalog, clearNixEvalCache } from "../../src/lib/nix-eval.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("nixEval (flake kitCatalog)", () => {
  test("evalLayer gitlab returns skills, mcp, hooks, sandbox", async () => {
    clearNixEvalCache();
    const layer = await evalLayer(ROOT, "gitlab");
    expect(layer.depends).toContain("git");
    expect(layer.skills.some((s) => s.name === "gitlab")).toBe(true);
    expect(layer.mcp.gitlab.command).toBe("npx");
    expect(layer.mcp.gitlab.env?.GITLAB_API_URL).toContain("gitlab.com");
    expect(layer.hooks.some((h) => h.id === "tool.before")).toBe(true);
    expect(layer.sandbox.networkAllow.some((n) => n.domain === "gitlab.com")).toBe(true);
    expect(layer.secretspec).toContain("secretspec.toml");
  });

  test("evalAgent resolves unique prefix unslop → unslop-sample", async () => {
    clearNixEvalCache();
    const agent = await evalAgent(ROOT, "unslop");
    expect(agent.name).toBe("unslop-sample");
    expect(agent.stack).toContain("unslop");
  });

  test("evalAgent devops expands depends into stack", async () => {
    clearNixEvalCache();
    const agent = await evalAgent(ROOT, "devops");
    expect(agent.stack).toEqual(["base", "git", "gitlab", "github"]);
    expect(agent.stackDeclared).toEqual(["base", "gitlab", "github"]);
  });

  test("evalCatalog lists layers and agents", async () => {
    clearNixEvalCache();
    const catalog = await evalCatalog(ROOT);
    expect(Object.keys(catalog.layers).sort()).toEqual([
      "base",
      "deepseek",
      "git",
      "git-ssh",
      "github",
      "github-skill",
      "gitlab",
      "shell",
      "unslop",
    ]);
    expect(catalog.layers.shell.packages.some((p) => p.includes("bash"))).toBe(true);
    expect(catalog.layers.git.packages.some((p) => p.includes("git"))).toBe(true);
    expect(catalog.layers.deepseek.packages.some((p) => p.includes("opencode"))).toBe(true);
    expect(catalog.agents.devops.stack).toContain("git");
    expect(catalog.agents["github-skill-demo"]).toBeTruthy();
    expect(catalog.agents["unslop-sample"].stack).toContain("shell");
    expect(catalog.agents["unslop-sample"].stack).toContain("unslop");
  });
});
