import { describe, expect, test } from "bun:test";
import { findCatalogAgent, resolveAgentName } from "../../src/lib/resolve-agent.ts";

const agents = [
  { name: "devops", compose: ["base", "git", "gitlab", "github"] },
  { name: "gitlab-only", compose: ["base", "git", "gitlab"] },
  { name: "github-skill-demo", compose: ["base", "github-skill"] },
  {
    name: "deepwriter",
    compose: ["base", "shell", "git", "git-ssh", "unslop", "deepseek"],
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
    scaffolder: { name: "agency-scaffolder", compose: ["flue"] },
    planner: { name: "agency-planner", compose: ["flue"] },
    deepwriter: { name: "deepwriter", compose: ["unslop"] },
  };

  test("looks up by exported agent name when the catalog key differs", () => {
    expect(findCatalogAgent(catalog, "agency-scaffolder").name).toBe(
      "agency-scaffolder",
    );
  });

  test("still looks up by catalog key when it matches .name", () => {
    expect(findCatalogAgent(catalog, "deepwriter").name).toBe("deepwriter");
  });
});
