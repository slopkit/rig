import { describe, expect, test } from "bun:test";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHmac } from "node:crypto";
import { createRuntimeApp } from "../src/app.ts";

function writeFixtureHome(dir: string, providers: unknown) {
  writeFileSync(
    join(dir, "trigger-providers.json"),
    JSON.stringify({ providers }, null, 2),
  );
}

const slackProvider = {
  id: "slack",
  auth: {
    env: "SLACK_SIGNING_SECRET",
    hmac: {
      header: "x-slack-signature",
      algorithm: "sha256",
      prefix: "v0=",
      message: "v0:{{headers.x-slack-request-timestamp}}:{{body}}",
    },
  },
  routes: [{ path: "webhooks/slack" }],
  kinds: {},
};

const gitlabProvider = {
  id: "gitlab",
  auth: {
    env: "GITLAB_TOKEN",
    header: "x-gitlab-token",
  },
  routes: [{ path: "webhooks/gitlab/:trigger" }],
  kinds: {},
};

const githubProvider = {
  id: "github",
  auth: {
    env: "GITHUB_SECRET",
    hmac: {
      header: "x-hub-signature-256",
      algorithm: "sha256",
      prefix: "sha256=",
      message: "{{body}}",
    },
  },
  routes: [{ path: "webhooks/github/:trigger" }],
  kinds: {},
};

function slackSignature(secret: string, timestamp: string, body: string): string {
  const message = `v0:${timestamp}:${body}`;
  const hmac = createHmac("sha256", secret).update(message).digest("hex");
  return `v0=${hmac}`;
}

describe("webhook ingress", () => {
  test("missing agent home is 404", async () => {
    const app = createRuntimeApp({ token: "rt", agentHomeFor: () => null });
    const res = await app.handle(
      new Request("http://x/v1/agents/ghost/webhooks/slack", {
        method: "POST",
        body: "{}",
      }),
    );
    expect(res.status).toBe(404);
  });

  test("webhook HMAC failure is 401 and is not Bearer-gated", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [slackProvider]);
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "SLACK_SIGNING_SECRET" ? "shush" : undefined),
    });
    const res = await app.handle(
      new Request("http://x/v1/agents/support/webhooks/slack", {
        method: "POST",
        headers: {
          "x-slack-signature": "v0=dead",
          "x-slack-request-timestamp": "1",
        },
        body: "{}",
      }),
    );
    expect(res.status).toBe(401);
  });

  test("valid Slack HMAC without Authorization returns 202", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [slackProvider]);
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "SLACK_SIGNING_SECRET" ? secret : undefined),
    });
    const body = JSON.stringify({ type: "event", event: { type: "app_mention" } });
    const ts = "1700000000";
    const sig = slackSignature(secret, ts, body);
    const res = await app.handle(
      new Request("http://x/v1/agents/support/webhooks/slack", {
        method: "POST",
        headers: {
          "x-slack-signature": sig,
          "x-slack-request-timestamp": ts,
        },
        body,
      }),
    );
    expect(res.status).toBe(202);
    expect(await res.json()).toEqual({ ok: true });
  });

  test("missing secret is 503", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [slackProvider]);
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: () => undefined,
    });
    const res = await app.handle(
      new Request("http://x/v1/agents/support/webhooks/slack", {
        method: "POST",
        headers: {
          "x-slack-signature": "v0=x",
          "x-slack-request-timestamp": "1",
        },
        body: "{}",
      }),
    );
    expect(res.status).toBe(503);
  });

  test("GitLab token header success returns 202", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [gitlabProvider]);
    const token = "gl-secret";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "GITLAB_TOKEN" ? token : undefined),
    });
    const res = await app.handle(
      new Request("http://x/v1/agents/devops/webhooks/gitlab/merge_request", {
        method: "POST",
        headers: {
          "x-gitlab-token": token,
          "x-gitlab-event": "Merge Request Hook",
        },
        body: JSON.stringify({ object_kind: "merge_request" }),
      }),
    );
    expect(res.status).toBe(202);
  });

  test("GitLab bad token is 401", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [gitlabProvider]);
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "GITLAB_TOKEN" ? "real" : undefined),
    });
    const res = await app.handle(
      new Request("http://x/v1/agents/devops/webhooks/gitlab/merge_request", {
        method: "POST",
        headers: { "x-gitlab-token": "wrong" },
        body: "{}",
      }),
    );
    expect(res.status).toBe(401);
  });

  test("GitHub HMAC with sha256= prefix and {{body}} message returns 202", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [githubProvider]);
    const secret = "gh-secret";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "GITHUB_SECRET" ? secret : undefined),
    });
    const body = JSON.stringify({
      action: "opened",
      pull_request: { number: 1 },
    });
    const sig = "sha256=" + createHmac("sha256", secret).update(body).digest("hex");
    const res = await app.handle(
      new Request("http://x/v1/agents/devops/webhooks/github/pull_request", {
        method: "POST",
        headers: {
          "x-hub-signature-256": sig,
          "x-github-event": "pull_request",
        },
        body,
      }),
    );
    expect(res.status).toBe(202);
  });

  test("no matching route is 404", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [slackProvider]);
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: () => "x",
    });
    const res = await app.handle(
      new Request("http://x/v1/agents/support/webhooks/unknown", {
        method: "POST",
        body: "{}",
      }),
    );
    expect(res.status).toBe(404);
  });
});
