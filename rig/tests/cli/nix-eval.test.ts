import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import { evalAgent, evalLayer, evalCatalog, evalLocalPath, clearNixEvalCache } from "../../src/lib/nix-eval.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("nixEval (flake rig.catalog)", () => {
  test("evalLayer gitlab returns skills, mcp, hooks, sandbox", async () => {
    clearNixEvalCache();
    const layer = await evalLayer(ROOT, "gitlab");
    expect(layer.depends).toContain("git");
    expect(layer.skills.some((s) => s.name === "gitlab")).toBe(true);
    expect(layer.mcp.gitlab.command).toBe("npx");
    expect(layer.mcp.gitlab.env?.GITLAB_API_URL).toContain("gitlab.com");
    expect(layer.hooks.some((h) => h.id === "tool.before")).toBe(true);
    expect(layer.sandbox.networkAllow.some((n) => n.domain === "gitlab.com")).toBe(true);
    expect(layer.secrets.GITLAB_TOKEN.required).toBe(true);
    expect(layer.secrets.GITLAB_TOKEN.secret).toBe(true);
    expect(layer.secrets.GITLAB_HOST.secret).toBe(false);
  }, 5_000);

  test("evalLayer supports hyphenated targeted output names", async () => {
    clearNixEvalCache();
    const layer = await evalLayer(ROOT, "git-ssh");
    expect(layer.name).toBe("git-ssh");
    expect(layer.depends).toEqual(["git"]);
  }, 5_000);

  test("evalAgent requires the exact agent name", async () => {
    clearNixEvalCache();
    const agent = await evalAgent(ROOT, "deepwriter");
    expect(agent.name).toBe("deepwriter");
    expect(agent.compose).toContain("unslop");
    expect(agent.compose[0]).toBe("base");
    await expect(evalAgent(ROOT, "unslop")).rejects.toThrow(
      /agent 'unslop' not found.*rig new agent unslop/,
    );
  }, 5_000);

  test("evalAgent devops expands compose dependencies", async () => {
    clearNixEvalCache();
    const agent = await evalAgent(ROOT, "devops");
    expect(agent.compose).toEqual(["base", "secret-guard", "git", "gitlab", "github"]);
    expect(agent.composeDeclared).toEqual(["secret-guard", "gitlab", "github"]);
  }, 5_000);

  test("evalLocalPath evaluates the referenced module instead of matching catalog names", async () => {
    clearNixEvalCache();
    const layer = await evalLocalPath(
      ROOT,
      join(ROOT, "layers", "git-ssh", "default.nix"),
      "layer",
      "local-git-ssh",
    );
    expect(layer.name).toBe("local-git-ssh");
    expect(layer.description).toContain("SSH");
  }, 5_000);

  test("evalCatalog lists layers and agents", async () => {
    clearNixEvalCache();
    const catalog = await evalCatalog(ROOT);
    expect(Object.keys(catalog.layers).sort()).toEqual([
      "agent-browser",
      "base",
      "chromium",
      "deepseek",
      "flue",
      "git",
      "git-ssh",
      "github",
      "github-skill",
      "github-triggers",
      "gitlab",
      "gitlab-triggers",
      "opencode",
      "secret-guard",
      "shell",
      "slack-mention-reactions",
      "slack-triggers",
      "slack-chat",
      "unslop",
    ]);
    expect(catalog.layers["agent-browser"].depends).toEqual(["chromium"]);
    expect(catalog.layers["agent-browser"].skills.some((s) => s.name === "core")).toBe(
      true,
    );
    expect(
      catalog.layers["agent-browser"].packages.some((p) => p.includes("agent-browser")),
    ).toBe(true);
    expect(
      catalog.layers["agent-browser"].packages.some((p) => p.includes("chromium")),
    ).toBe(false);
    expect(catalog.layers.chromium.packages.some((p) => p.includes("chromium"))).toBe(
      true,
    );
    expect(catalog.layers.shell.packages.some((p) => p.includes("bash"))).toBe(true);
    expect(catalog.layers.git.packages.some((p) => p.includes("git"))).toBe(true);
    expect(catalog.layers.deepseek.packages.some((p) => p.includes("opencode"))).toBe(
      false,
    );
    expect(catalog.layers.opencode.packages.some((p) => p.includes("opencode"))).toBe(
      true,
    );
    expect(catalog.agents.devops.compose).toContain("git");
    expect(catalog.agents.devops.compose).not.toContain("opencode");
    expect(catalog.agents.devops.compose[0]).toBe("base");
    expect(catalog.agents["github-skill-demo"]).toBeTruthy();
    expect(catalog.agents["github-skill-demo"].compose[0]).toBe("base");
    expect(catalog.agents["github-skill-demo"].compose).toContain("github-skill");
    expect(catalog.layers.base.image).toBe("repo.slopkit.dev/base:latest");
    expect(catalog.layers.deepseek.models.default).toBe("deepseek/deepseek-chat");
    expect(catalog.layers.deepseek.models.providers.deepseek.kind).toBe(
      "openai-compatible",
    );
    expect(catalog.agents.devops.skills?.some((s) => s.name === "gitlab")).toBe(true);
    expect(catalog.agents.devops.harnesses).toEqual(["claude", "flue"]);
    expect(catalog.agents.deepwriter.compose).toContain("shell");
    expect(catalog.agents.deepwriter.compose).toContain("unslop");
    expect(catalog.agents.deepwriter.compose).toContain("opencode");
    expect(catalog.agents.support).toBeTruthy();
    expect(catalog.agents.support.compose).toContain("slack-triggers");
    expect(catalog.agents.support.compose).toContain("slack-mention-reactions");
    expect(catalog.agents["slack-agent"]).toBeTruthy();
    expect(catalog.agents["slack-agent"].compose).toContain("slack-chat");
    expect(catalog.agents["slack-agent"].compose).toContain("deepseek");
    expect(catalog.agents["slack-agent"].compose).toContain("opencode");
    expect(catalog.agents["slack-agent"].compose).toContain("secret-guard");
  }, 30_000);
});
