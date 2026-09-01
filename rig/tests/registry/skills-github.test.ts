import { describe, expect, test } from "bun:test";
import { parseGithubSkillRepo } from "../../src/lib/skills-github.ts";

describe("parseGithubSkillRepo", () => {
  test("parses https github url", () => {
    expect(parseGithubSkillRepo("https://github.com/vercel-labs/skills")).toEqual({
      owner: "vercel-labs",
      repo: "skills",
      url: "https://github.com/vercel-labs/skills",
    });
  });

  test("parses owner/repo shorthand", () => {
    expect(parseGithubSkillRepo("vercel-labs/skills")).toEqual({
      owner: "vercel-labs",
      repo: "skills",
      url: "https://github.com/vercel-labs/skills",
    });
  });

  test("rejects garbage", () => {
    expect(() => parseGithubSkillRepo("not-a-repo")).toThrow(/invalid/);
  });
});
