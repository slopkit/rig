import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../..");

function read(rel: string): string {
  return readFileSync(join(ROOT, rel), "utf8");
}

describe("agency child wiring", () => {
  test("enables preview environments in slopkit config", () => {
    expect(read(".slopkit/config.ts")).toContain("previewEnvironments: true");
  });

  test("points KIT_WEBHOOK_URL at the production relay", () => {
    const ci = read(".gitlab-ci.yml");
    expect(ci).toContain("KIT_WEBHOOK_URL: https://relay.slopkit.dev/hooks/gitlab");
  });

  test("defines review and stop jobs with a one-day auto stop", () => {
    const ci = read(".gitlab-ci.yml");
    expect(ci).toMatch(/deploy_review:\s*\n(?:  .*\n)*  extends: \.push:review/);
    expect(ci).toMatch(/stop_review:\s*\n(?:  .*\n)*  extends: \.push:stop-review/);
    expect(ci).toContain("auto_stop_in: 1 day");
    expect(ci).toContain("on_stop: stop_review");
  });
});
