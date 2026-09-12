/**
 * Catalog contract: the runtime must read exactly what `materialize.nix`
 * writes. `trigger-providers.json` carries `providers` as an id-keyed object
 * (that is what the engine `triggers-catalog` check asserts) and `kinds.*.match`
 * as flat keys (`payload.<path>` / `<header name>`).
 *
 * These fixtures are copied from the engine output shape on purpose — array
 * fixtures hid a 404/204 bug on every real webhook.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHmac } from "node:crypto";
import {
  matchRoute,
  readTriggerProviders,
} from "../src/triggers/catalog.ts";
import { matchKinds } from "../src/triggers/match.ts";
import { createRuntimeApp } from "../src/app.ts";

/** Exactly `builtins.toJSON { providers = agent.triggerProviders; }`. */
const engineShapedCatalog = {
  providers: {
    slack: {
      auth: {
        env: "SLACK_SIGNING_SECRET",
        header: null,
        hmac: {
          algorithm: "sha256",
          header: "x-slack-signature",
          message: "v0:{{headers.x-slack-request-timestamp}}:{{body}}",
          prefix: "v0=",
        },
      },
      id: "slack",
      kinds: {
        app_mention: {
          dedup: { header: null, payload: "event_id" },
          match: { "payload.event.type": "app_mention" },
          respond: null,
        },
        url_verification: {
          dedup: { header: null, payload: null },
          match: { "payload.type": "url_verification" },
          respond: {
            body: '{"challenge":"{{payload.challenge}}"}',
            contentType: "application/json",
          },
        },
      },
      routes: [{ path: "webhooks/slack" }],
    },
    gitlab: {
      auth: { env: "GITLAB_WEBHOOK_TOKEN", header: "x-gitlab-token", hmac: null },
      id: "gitlab",
      kinds: {
        merge_request: {
          dedup: { header: "x-gitlab-event-uuid", payload: null },
          match: { "x-gitlab-event": "Merge Request Hook" },
          respond: null,
        },
      },
      routes: [{ path: "webhooks/gitlab/:trigger" }],
    },
  },
};

// The engine fixture declares `dedup.payload`, so keep the dedup table in a
// temp dir instead of the developer's real `$XDG_DATA_HOME/rig`.
const prevDataDir = process.env.RIG_DATA_DIR;

beforeAll(() => {
  process.env.RIG_DATA_DIR = mkdtempSync(join(tmpdir(), "rig-cat-data-"));
});

afterAll(() => {
  if (prevDataDir === undefined) delete process.env.RIG_DATA_DIR;
  else process.env.RIG_DATA_DIR = prevDataDir;
});

function writeEngineHome(): string {
  const home = mkdtempSync(join(tmpdir(), "rig-cat-"));
  writeFileSync(
    join(home, "trigger-providers.json"),
    JSON.stringify(engineShapedCatalog, null, 2) + "\n",
  );
  return home;
}

describe("trigger catalog reader (engine shape)", () => {
  test("id-keyed providers object normalizes to an array", () => {
    const catalog = readTriggerProviders(writeEngineHome());
    expect(catalog).not.toBeNull();
    const ids = catalog!.providers.map((p) => p.id).sort();
    expect(ids).toEqual(["gitlab", "slack"]);
  });

  test("routes from the keyed object still match", () => {
    const catalog = readTriggerProviders(writeEngineHome())!;
    const slack = matchRoute("webhooks/slack", catalog.providers);
    expect(slack?.provider.id).toBe("slack");
    const gitlab = matchRoute("webhooks/gitlab/mr", catalog.providers);
    expect(gitlab?.provider.id).toBe("gitlab");
    expect(gitlab?.params.trigger).toBe("mr");
  });

  test("flat payload and header match keys select the kind", () => {
    const catalog = readTriggerProviders(writeEngineHome())!;
    const slack = catalog.providers.find((p) => p.id === "slack")!;
    const gitlab = catalog.providers.find((p) => p.id === "gitlab")!;

    const mention = matchKinds(slack, {
      headers: {},
      payload: { event: { type: "app_mention" } },
    });
    expect(mention.map((m) => m.name)).toEqual(["app_mention"]);

    const mr = matchKinds(gitlab, {
      headers: { "x-gitlab-event": "Merge Request Hook" },
      payload: { object_kind: "merge_request" },
    });
    expect(mr.map((m) => m.name)).toEqual(["merge_request"]);

    const miss = matchKinds(gitlab, {
      headers: { "x-gitlab-event": "Push Hook" },
      payload: {},
    });
    expect(miss).toEqual([]);
  });

  test("a broken catalog is null (not a throw)", () => {
    const home = mkdtempSync(join(tmpdir(), "rig-cat-"));
    writeFileSync(join(home, "trigger-providers.json"), "{ not json");
    expect(readTriggerProviders(home)).toBeNull();
  });

  test("engine-shaped catalog serves a real webhook with 202", async () => {
    const home = writeEngineHome();
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
    });
    const body = JSON.stringify({
      event: { type: "app_mention", text: "hi" },
      event_id: "evt-engine-1",
    });
    const ts = "1700000000";
    const sig =
      "v0=" +
      createHmac("sha256", secret).update(`v0:${ts}:${body}`).digest("hex");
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
    expect(res.status).toBe(202);
  });
});
