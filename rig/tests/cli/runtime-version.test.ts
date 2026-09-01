import { describe, expect, test } from "bun:test";
import { runtimeMatchesCli } from "../../src/lib/serve.ts";
import { RUNTIME_VERSION } from "../../../runtime/src/version.ts";

describe("runtimeMatchesCli", () => {
  test("keeps a runtime that reports this CLI's version", () => {
    expect(runtimeMatchesCli({ ok: true, version: RUNTIME_VERSION })).toBe(true);
  });

  test("restarts when version is missing or different", () => {
    expect(runtimeMatchesCli(null)).toBe(false);
    expect(runtimeMatchesCli({ ok: true })).toBe(false);
    expect(runtimeMatchesCli({ ok: true, version: "0.0.0" })).toBe(false);
    expect(runtimeMatchesCli({ ok: true, capabilities: ["session-fs"] })).toBe(
      false,
    );
  });
});
