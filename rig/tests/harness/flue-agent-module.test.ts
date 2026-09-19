import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, test } from "bun:test";

const flueNix = readFileSync(
  join(import.meta.dir, "../../../modules/harness/flue.nix"),
  "utf8",
);

describe("flue harness agent module", () => {
  test("does not special-case Agency names or package paths", () => {
    expect(flueNix).not.toContain("isAgency");
    expect(flueNix).not.toContain("roleNames");
    expect(flueNix).not.toContain("agencyRoot");
    expect(flueNix).not.toContain("@slopkit/agency");
    expect(flueNix).not.toContain("hasPrefix \"agency-\"");
    expect(flueNix).not.toContain("services.json");
  });
});
