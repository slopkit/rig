import { describe, expect, test } from "bun:test";
import {
  parseStackFromNix,
  parseSkillDescription,
  parseDependsFromNix,
  parseHooksFromNix,
  parseSkillsFromNix,
  parseMcpFromNix,
  parseSecretspecFromNix,
} from "../../src/lib/parse.ts";

describe("parseStackFromNix", () => {
  test("extracts quoted layer names", () => {
    const nix = `stack = [ "base" "gitlab" "github" ];`;
    expect(parseStackFromNix(nix)).toEqual(["base", "gitlab", "github"]);
  });
});

describe("parseDependsFromNix", () => {
  test("extracts depends list", () => {
    const nix = `depends = [ "git" "base" ];\nskills = [];`;
    expect(parseDependsFromNix(nix)).toEqual(["git", "base"]);
  });

  test("returns empty when missing", () => {
    expect(parseDependsFromNix("skills = [];")).toEqual([]);
  });
});

describe("parseHooksFromNix", () => {
  test("extracts portable hooks", () => {
    const nix = `
      hooks = [
        { id = "tool.before"; command = "echo hi"; }
        { id = "session.start"; command = "true"; }
      ];
    `;
    expect(parseHooksFromNix(nix)).toEqual([
      { id: "tool.before", command: "echo hi" },
      { id: "session.start", command: "true" },
    ]);
  });
});

describe("parseSkillDescription", () => {
  test("reads frontmatter description", () => {
    const md = `---\nname: x\ndescription: Hello world\n---\n\n# Hi\n`;
    expect(parseSkillDescription(md)).toBe("Hello world");
  });
});

describe("parseSkillsFromNix", () => {
  test("parses local and github skill entries", () => {
    const nix = `
      skills = [
        { name = "gitlab"; path = ./SKILL.md; }
        { name = "find-skills"; repo = "vercel-labs/skills"; skill = "find-skills"; }
      ];
    `;
    expect(parseSkillsFromNix(nix)).toEqual([
      { name: "gitlab", path: "SKILL.md", repo: undefined, skill: undefined },
      {
        name: "find-skills",
        path: undefined,
        repo: "vercel-labs/skills",
        skill: "find-skills",
      },
    ]);
  });
});

describe("parseMcpFromNix", () => {
  test("parses mcp server blocks", () => {
    const nix = `
      mcp.gitlab = {
        command = "npx";
        args = [ "-y" "pkg" ];
        secretsScope = "gitlab";
        env = { GITLAB_API_URL = "https://gitlab.com/api/v4"; };
      };
    `;
    const mcp = parseMcpFromNix(nix);
    expect(mcp.gitlab.command).toBe("npx");
    expect(mcp.gitlab.args).toEqual(["-y", "pkg"]);
    expect(mcp.gitlab.secretsScope).toBe("gitlab");
    expect(mcp.gitlab.env?.GITLAB_API_URL).toBe("https://gitlab.com/api/v4");
  });
});

describe("parseSecretspecFromNix", () => {
  test("parses relative secretspec path", () => {
    expect(parseSecretspecFromNix(`secretspec = ./secretspec.toml;`)).toBe(
      "secretspec.toml",
    );
  });
});
