import { describe, expect, test } from "bun:test";
import {
  transcriptAssetPath,
  transcriptContentType,
} from "../src/web/transcript-static.ts";

describe("transcript static", () => {
  test("maps /transcript/ to index.html when the build exists", () => {
    const file = transcriptAssetPath("/transcript/");
    expect(file === null || file.endsWith("index.html")).toBe(true);
    if (file) expect(transcriptContentType(file)).toContain("text/html");
  });

  test("rejects path escape", () => {
    expect(transcriptAssetPath("/transcript/../package.json")).toBeNull();
  });
});
