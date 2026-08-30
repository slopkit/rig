import { describe, expect, test } from "bun:test";
import { parseStackFromNix, parseSkillDescription } from "../../src/lib/parse.ts";

describe("parseStackFromNix", () => {
  test("extracts quoted layer names", () => {
    const nix = `stack = [ "base" "gitlab" "github" ];`;
    expect(parseStackFromNix(nix)).toEqual(["base", "gitlab", "github"]);
  });
});

describe("parseSkillDescription", () => {
  test("reads frontmatter description", () => {
    const md = `---\nname: x\ndescription: Hello world\n---\n\n# Hi\n`;
    expect(parseSkillDescription(md)).toBe("Hello world");
  });
});
