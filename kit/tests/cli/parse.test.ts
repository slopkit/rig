import { describe, expect, test } from "bun:test";
import {
  parseStackFromNix,
  parseSkillDescription,
  parseDependsFromNix,
  parseHooksFromNix,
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
