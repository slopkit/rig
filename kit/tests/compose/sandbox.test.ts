import { describe, expect, test } from "bun:test";
import { mergeSandbox, emptySandbox } from "../../src/lib/sandbox.ts";

describe("mergeSandbox", () => {
  test("default empty deny", () => {
    expect(mergeSandbox([])).toEqual(emptySandbox());
  });

  test("later layers widen network allows", () => {
    const m = mergeSandbox([
      { networkAllow: [{ domain: "gitlab.com" }], fsWriteAllow: ["/workspace"] },
      { networkAllow: [{ domain: "github.com" }], fsWriteAllow: ["/tmp/kit"] },
    ]);
    expect(m.networkAllow.map((x) => ("domain" in x ? x.domain : "")).sort()).toEqual([
      "github.com",
      "gitlab.com",
    ]);
    expect(m.fsWriteAllow.sort()).toEqual(["/tmp/kit", "/workspace"]);
  });
});
