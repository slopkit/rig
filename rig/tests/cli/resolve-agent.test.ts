import { describe, expect, test } from "bun:test";
import { findCatalogAgent, resolveAgentName } from "../../src/lib/resolve-agent.ts";

const agents = [
  { name: "devops", stack: ["base", "git", "gitlab", "github"] },
  { name: "gitlab-only", stack: ["base", "git", "gitlab"] },
  { name: "github-skill-demo", stack: ["base", "github-skill"] },
  {
    name: "deepwriter",
    stack: ["base", "shell", "git", "git-ssh", "unslop", "deepseek"],
  },
];

describe("resolveAgentName", () => {
  test("exact agent name", () => {
    expect(resolveAgentName("deepwriter", agents)).toEqual({
      name: "deepwriter",
    });
  });

  test("does not alias a unique hyphen prefix", () => {
    expect(() => resolveAgentName("gitlab", agents)).toThrow(
      /unknown agent 'gitlab'.*deepwriter/,
    );
  });

  test("does not alias a layer name", () => {
    expect(() => resolveAgentName("unslop", agents)).toThrow(
      /unknown agent 'unslop'/,
    );
    expect(() => resolveAgentName("deepseek", agents)).toThrow(
      /unknown agent 'deepseek'/,
    );
    expect(() => resolveAgentName("git", agents)).toThrow(/unknown agent 'git'/);
  });

  test("unknown name lists known agents", () => {
    expect(() => resolveAgentName("nope", agents)).toThrow(
      /unknown agent 'nope'.*deepwriter/,
    );
  });
});

describe("findCatalogAgent", () => {
  const catalog = {
    scaffolder: { name: "agency-scaffolder", stack: ["flue"] },
    planner: { name: "agency-planner", stack: ["flue"] },
    deepwriter: { name: "deepwriter", stack: ["unslop"] },
  };

  test("looks up by kitAgent.name when the catalog key differs", () => {
    expect(findCatalogAgent(catalog, "agency-scaffolder").name).toBe(
      "agency-scaffolder",
    );
  });

  test("still looks up by catalog key when it matches .name", () => {
    expect(findCatalogAgent(catalog, "deepwriter").name).toBe("deepwriter");
  });
});
