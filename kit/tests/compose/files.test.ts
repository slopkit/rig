import { describe, expect, test } from "bun:test";
import { mergeFiles } from "../../src/lib/files.ts";

describe("mergeFiles", () => {
  test("merges AGENTS.md in stack order", () => {
    const r = mergeFiles(
      [
        { path: "AGENTS.md", content: "from base\n", layer: "base" },
        { path: "AGENTS.md", content: "from gitlab\n", layer: "gitlab" },
      ],
      { mergeable: ["AGENTS.md"] },
    );
    expect(r.errors).toEqual([]);
    expect(r.files.get("AGENTS.md")).toContain("from base");
    expect(r.files.get("AGENTS.md")).toContain("from gitlab");
    expect(r.files.get("AGENTS.md")!.indexOf("from base")).toBeLessThan(
      r.files.get("AGENTS.md")!.indexOf("from gitlab"),
    );
  });

  test("conflicts on differing non-mergeable paths", () => {
    const r = mergeFiles(
      [
        { path: "config.yml", content: "a", layer: "a" },
        { path: "config.yml", content: "b", layer: "b" },
      ],
      { mergeable: ["AGENTS.md"] },
    );
    expect(r.errors.length).toBe(1);
  });

  test("identical content is ok", () => {
    const r = mergeFiles(
      [
        { path: "config.yml", content: "same", layer: "a" },
        { path: "config.yml", content: "same", layer: "b" },
      ],
      { mergeable: [] },
    );
    expect(r.errors).toEqual([]);
    expect(r.files.get("config.yml")).toBe("same");
  });
});
