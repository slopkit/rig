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

  test("generates a preview RIG_RUNTIME_TOKEN without openssl", () => {
    const ci = read(".gitlab-ci.yml");
    const start = ci.indexOf("deploy_review:");
    const end = ci.indexOf("stop_review:");
    expect(start).toBeGreaterThan(-1);
    expect(end).toBeGreaterThan(start);
    const review = ci.slice(start, end);
    expect(review).toContain("RIG_RUNTIME_TOKEN");
    expect(review).not.toContain("openssl");
    expect(review).toContain("/dev/urandom");
    expect(review).toContain("${#RIG_RUNTIME_TOKEN}");
  });
});

describe("deploy.nix preview isolation", () => {
  test("branches on PUSH_PREVIEW and uses a 5Gi preview volume", () => {
    const nix = read("deploy.nix");
    expect(nix).toContain("variables.PUSH_PREVIEW");
    expect(nix).toContain("5Gi");
    expect(nix).toContain("20Gi");
  });

  test("keeps GitLab and Flue secrets off the preview env", () => {
    const nix = read("deploy.nix");
    expect(nix).toContain("if preview then {} else");
    expect(nix).toMatch(/KIT_TOKEN_SCAFFOLDER/);
    expect(nix).toMatch(/FLUE_DATABASE_URL/);
    expect(nix).toContain("DEEPSEEK_API_KEY");
    expect(nix).toContain("SLACK_SIGNING_SECRET");
    expect(nix).toContain("SLACK_BOT_TOKEN");
    expect(nix).toContain("privileged = true");
  });
});

describe("slopkit-agency skill", () => {
  test("asks local vs dispatch vs execute without the skill", () => {
    const skill = read(".cursor/skills/slopkit-agency/SKILL.md");
    expect(skill).toContain("name: slopkit-agency");
    expect(skill).toContain("Keep in Cursor");
    expect(skill).toContain("Dispatch to Rig");
    expect(skill).toContain("Execute without the Agency skill");
    expect(skill).not.toContain("mr_set_status");
    expect(skill).not.toContain("disable-model-invocation: true");
  });
});

describe("AGENTS.md agency loop", () => {
  test("records the three-way ask and production webhook", () => {
    const md = read("AGENTS.md");
    expect(md).toContain("Keep in Cursor");
    expect(md).toContain("Dispatch to Rig");
    expect(md).toContain("Execute without the Agency skill");
    expect(md).toContain("https://relay.slopkit.dev/hooks/gitlab");
    expect(md).toContain(".slopkit/");
  });
});
