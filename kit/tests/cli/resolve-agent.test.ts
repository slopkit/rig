import { describe, expect, test } from "bun:test";
import { resolveAgentName } from "../../src/lib/resolve-agent.ts";

const agents = [
  { name: "devops", stack: ["base", "git", "gitlab", "github"] },
  { name: "gitlab-only", stack: ["base", "git", "gitlab"] },
  { name: "github-skill-demo", stack: ["base", "github-skill"] },
  {
    name: "unslop-sample",
    stack: ["base", "shell", "git", "git-ssh", "unslop", "deepseek"],
  },
];

describe("resolveAgentName", () => {
  test("exact agent name", () => {
    expect(resolveAgentName("unslop-sample", agents)).toEqual({
      name: "unslop-sample",
    });
  });

  test("unique hyphen prefix (unslop → unslop-sample)", () => {
    expect(resolveAgentName("unslop", agents)).toEqual({
      name: "unslop-sample",
      aliasedFrom: "unslop",
    });
  });

  test("unique hyphen prefix (gitlab → gitlab-only)", () => {
    expect(resolveAgentName("gitlab-only", agents).name).toBe("gitlab-only");
    expect(resolveAgentName("gitlab", agents)).toEqual({
      name: "gitlab-only",
      aliasedFrom: "gitlab",
    });
  });

  test("does not treat git as a prefix of gitlab-only", () => {
    expect(() => resolveAgentName("git", agents)).toThrow(/is a layer/);
  });

  test("unique layer used by one agent", () => {
    expect(resolveAgentName("deepseek", agents)).toEqual({
      name: "unslop-sample",
      aliasedFrom: "deepseek",
    });
  });

  test("unknown name lists known agents", () => {
    expect(() => resolveAgentName("nope", agents)).toThrow(
      /unknown agent 'nope'.*unslop-sample/,
    );
  });
});
