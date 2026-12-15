import assert from "node:assert/strict";
import { test } from "node:test";
import {
  createSubmissionScope,
  parseSessionKey,
  scopeAdapter,
} from "../src/submission-scope.mjs";

function submission(agent, id, submissionId = `${agent}/${id}`) {
  return { submissionId, input: { agent, id } };
}

function sessionKey(agent, id) {
  return `agent-session:${JSON.stringify([agent, id, "default", "default"])}`;
}

const rows = [
  submission("janitor", "kit-janitor-1"),
  submission("developer", "kit-mr-1-developer"),
  submission("janitor", "kit-janitor-2"),
];

function fakeAdapter() {
  const calls = [];
  const submissionStore = {
    marker: "store",
    async listUnreadySubmissions() {
      return rows;
    },
    async listRunnableSubmissions() {
      return rows;
    },
    async listRunningSubmissions() {
      return rows;
    },
    async listExpiredSubmissions() {
      return rows;
    },
    async listPendingSubmissionSettlements() {
      return [
        { submissionId: "a", sessionKey: sessionKey("janitor", "kit-janitor-1") },
        { submissionId: "b", sessionKey: sessionKey("developer", "kit-mr-1-developer") },
        { submissionId: "c", sessionKey: "garbage" },
      ];
    },
    async getSubmission(id) {
      calls.push(["getSubmission", id, this.marker]);
      return null;
    },
  };
  return {
    calls,
    adapter: {
      migrate() {
        calls.push(["migrate"]);
      },
      connect() {
        return {
          submissionStore,
          conversationStreamStore: "streams",
          attachmentStore: "attachments",
        };
      },
      close() {
        calls.push(["close"]);
      },
    },
  };
}

test("lists only submissions of instances this server has served", async () => {
  const scope = createSubmissionScope(["janitor"]);
  const { adapter } = fakeAdapter();
  const stores = await scopeAdapter(adapter, scope).connect();
  const store = stores.submissionStore;

  assert.deepEqual(await store.listExpiredSubmissions(), []);

  scope.claim("kit-janitor-1");
  for (const listing of [
    "listUnreadySubmissions",
    "listRunnableSubmissions",
    "listRunningSubmissions",
    "listExpiredSubmissions",
  ]) {
    assert.deepEqual(
      (await store[listing]()).map((row) => row.submissionId),
      ["janitor/kit-janitor-1"],
      listing,
    );
  }
  assert.deepEqual(
    (await store.listPendingSubmissionSettlements()).map((s) => s.submissionId),
    ["a"],
  );
});

test("an instance id of another agent is not owned", async () => {
  const scope = createSubmissionScope(["janitor"]);
  scope.claim("kit-mr-1-developer");
  const { adapter } = fakeAdapter();
  const store = (await scopeAdapter(adapter, scope).connect()).submissionStore;
  assert.deepEqual(await store.listExpiredSubmissions(), []);
});

test("passes the other stores and point calls through", async () => {
  const scope = createSubmissionScope(["janitor"]);
  const { adapter, calls } = fakeAdapter();
  const scoped = scopeAdapter(adapter, scope);
  await scoped.migrate();
  const stores = await scoped.connect();
  assert.equal(stores.conversationStreamStore, "streams");
  assert.equal(stores.attachmentStore, "attachments");
  await stores.submissionStore.getSubmission("x");
  assert.equal(stores.submissionStore.marker, "store");
  await scoped.close();
  assert.deepEqual(calls, [
    ["migrate"],
    ["getSubmission", "x", "store"],
    ["close"],
  ]);
});

test("parses Flue session storage keys", () => {
  assert.deepEqual(parseSessionKey(sessionKey("planner", "kit-mr-4-planner")), [
    "planner",
    "kit-mr-4-planner",
  ]);
  assert.equal(parseSessionKey("agent-session:not json"), undefined);
  assert.equal(parseSessionKey("other:[]"), undefined);
  assert.equal(parseSessionKey(undefined), undefined);
});
