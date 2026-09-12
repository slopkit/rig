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

  test("kind match miss is 204", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [
      {
        ...slackProvider,
        kinds: {
          app_mention: { match: { "payload.event.type": "app_mention" } },
        },
      },
    ]);
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "SLACK_SIGNING_SECRET" ? secret : undefined),
    });
    // push event does not match app_mention
    const body = JSON.stringify({ event: { type: "push" } });
    const ts = "1700000000";
    const sig = slackSignature(secret, ts, body);
    const res = await app.handle(
      new Request("http://x/v1/agents/support/webhooks/slack", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-slack-signature": sig,
          "x-slack-request-timestamp": ts,
        },
        body,
      }),
    );
    expect(res.status).toBe(204);
  });

  test("url_verification returns challenge and does not prompt", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
    writeFixtureHome(home, [
      {
        ...slackProvider,
        kinds: {
          url_verification: {
            match: { "payload.type": "url_verification" },
            respond: {
              contentType: "application/json",
              body: '{"challenge":"{{payload.challenge}}"}',
            },
          },
        },
      },
    ]);
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      secretsFor: (_a, env) => (env === "SLACK_SIGNING_SECRET" ? secret : undefined),
    });
    const challenge = "abc-123-challenge";
    const body = JSON.stringify({ type: "url_verification", challenge });
    const ts = "1700000000";
    const sig = slackSignature(secret, ts, body);
    const res = await app.handle(
      new Request("http://x/v1/agents/support/webhooks/slack", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-slack-signature": sig,
          "x-slack-request-timestamp": ts,
        },
        body,
      }),
    );
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toBe("application/json");
    expect(await res.json()).toEqual({ challenge });
  });

  test("duplicate dedup key is 204", async () => {
    const dataDir = mkdtempSync(join(tmpdir(), "rig-data-"));
    const prevData = process.env.RIG_DATA_DIR;
    process.env.RIG_DATA_DIR = dataDir;
    try {
      const home = mkdtempSync(join(tmpdir(), "rig-wh-"));
      writeFixtureHome(home, [
        {
          ...slackProvider,
          kinds: {
            app_mention: {
              match: { "payload.event.type": "app_mention" },
              dedup: { header: null, payload: "event_id" },
            },
          },
        },
      ]);
      const secret = "shush";
      const app = createRuntimeApp({
        token: "rt",
        agentHomeFor: () => home,
        secretsFor: (_a, env) => (env === "SLACK_SIGNING_SECRET" ? secret : undefined),
      });
      const send = async () => {
        const body = JSON.stringify({
          event: { type: "app_mention" },
          event_id: "evt-1",
        });
        const ts = "1700000000";
        const sig = slackSignature(secret, ts, body);
        return await app.handle(
          new Request("http://x/v1/agents/support/webhooks/slack", {
            method: "POST",
            headers: {
              "content-type": "application/json",
              "x-slack-signature": sig,
              "x-slack-request-timestamp": ts,
            },
            body,
          }),
        );
      };
      const first = await send();
      expect(first.status).toBe(202);
      const second = await send();
      expect(second.status).toBe(204);
    } finally {
      if (prevData === undefined) delete process.env.RIG_DATA_DIR;
      else process.env.RIG_DATA_DIR = prevData;
    }
  });
});
