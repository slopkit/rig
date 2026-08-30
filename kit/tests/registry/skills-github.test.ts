import { describe, expect, test } from "bun:test";
import { githubSkillArgs, parseGithubSkillRepo } from "../../src/lib/skills-github.ts";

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
});

describe("githubSkillArgs", () => {
  test("builds npx skills add argv", () => {
    expect(githubSkillArgs("https://github.com/vercel-labs/skills", "find-skills")).toEqual([
      "skills",
      "add",
      "https://github.com/vercel-labs/skills",
      "--skill",
      "find-skills",
    ]);
  });

  test("omits --skill when unset", () => {
    expect(githubSkillArgs("owner/repo")).toEqual([
      "skills",
      "add",
      "https://github.com/owner/repo",
    ]);
  });
});
