import { describe, expect, test } from "bun:test";
import { resolveDepends } from "../../src/lib/compose.ts";

describe("resolveDepends", () => {
  test("inserts depends before depender", () => {
    const layers = {
      base: { depends: [] },
      git: { depends: ["base"] },
      gitlab: { depends: ["git"] },
    };
    expect(resolveDepends(layers, ["gitlab"])).toEqual(["base", "git", "gitlab"]);
  });

  test("rejects cycles", () => {
    expect(() =>
      resolveDepends({ a: { depends: ["b"] }, b: { depends: ["a"] } }, ["a"]),
    ).toThrow(/cycle/i);
  });
});
