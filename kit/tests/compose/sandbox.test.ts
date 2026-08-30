import { describe, expect, test } from "bun:test";
import { mergeSandbox, emptySandbox, validateNetworkSelector } from "../../src/lib/sandbox.ts";

describe("mergeSandbox", () => {
  test("default empty deny", () => {
    expect(mergeSandbox([])).toEqual(emptySandbox());
  });

  test("later layers widen network allows", () => {
    const m = mergeSandbox([
      {
        networkAllow: [{ domain: "gitlab.com" }],
        networkDeny: [],
        fsWriteAllow: ["/workspace"],
        fsWriteDeny: [],
      },
      {
        networkAllow: [{ domain: "github.com" }],
        networkDeny: [],
        fsWriteAllow: ["/tmp/kit"],
        fsWriteDeny: [],
      },
    ]);
    expect(m.networkAllow.map((x) => ("domain" in x ? x.domain : "")).sort()).toEqual([
      "github.com",
      "gitlab.com",
    ]);
    expect(m.fsWriteAllow.sort()).toEqual(["/tmp/kit", "/workspace"]);
  });

  test("later deny wins over earlier allow for same selector", () => {
    const m = mergeSandbox([
      {
        networkAllow: [{ domain: "evil.com" }],
        networkDeny: [],
        fsWriteAllow: ["/tmp"],
        fsWriteDeny: [],
      },
      {
        networkAllow: [],
        networkDeny: [{ domain: "evil.com" }],
        fsWriteAllow: [],
        fsWriteDeny: ["/tmp"],
      },
    ]);
    expect(m.networkAllow).toEqual([]);
    expect(m.networkDeny.map((n) => n.domain)).toEqual(["evil.com"]);
    expect(m.fsWriteAllow).toEqual([]);
    expect(m.fsWriteDeny).toEqual(["/tmp"]);
  });

  test("validateNetworkSelector rejects empty domain", () => {
    expect(() => validateNetworkSelector({ domain: "" }, "allow")).toThrow(/malformed/);
  });

  test("validateNetworkSelector rejects cidr without slash", () => {
    expect(() => validateNetworkSelector({ cidr: "10.0.0.0" }, "deny")).toThrow(/cidr/);
  });
});
