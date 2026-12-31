import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  gitEntriesFrom,
  mergeRemote,
  mergeRigUpdate,
  mergeSessionContext,
  normalizeGitStatus,
  parseUnifiedDiff,
  showSession,
} from "../src/web/session-data.js";

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

/** A runtime that answers `bodies` by route, or fails with null. */
function stubRuntime(bodies) {
  const calls = [];
  globalThis.fetch = async (url, init) => {
    calls.push([String(url), init]);
    const route = String(url).replace("http://runtime.test/v1/sessions/s1", "");
    const body = bodies[route];
    if (body instanceof Error) throw body;
    return { ok: body !== undefined, json: async () => body };
  };
  return calls;
}

/** The element as `showSession` sees it. */
function stubChat() {
  const chat = {
    session: {},
    settled: 0,
    setSession: (patch) => Object.assign(chat.session, patch),
    finishTurn: () => (chat.settled += 1),
  };
  return chat;
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
const base = { agent: "local", repo: "acme/site" };

describe("showSession", () => {
  it("fills the context, git and diff panes with the bearer token in the header only", async () => {
    const calls = stubRuntime({
      "/context": { agent: "remote", context: { model: "opus" } },
      "/git/status": { entries: [{ path: "a.ts", status: " M" }] },
      "/git/diff": { diff: "diff --git a/a.ts b/a.ts\n@@ -1 +1 @@\n-old\n+new" },
    });
    const chat = stubChat();
    showSession(chat, { baseUrl: "http://runtime.test", sessionId: "s1", token: "s3cr3t" });
    await settle();
    assert.equal(chat.session.agent, "remote");
    assert.deepEqual(chat.session.context, [["model", "opus"]]);
    assert.deepEqual(chat.session.git, [{ path: "a.ts", status: "modified" }]);
    assert.deepEqual(chat.session.diffs, [{ name: "a.ts", old: "old", new: "new" }]);
    assert.equal(calls.length, 3);
    for (const [url, init] of calls) {
      assert.ok(!url.includes("s3cr3t"));
      assert.deepEqual(init, { headers: { authorization: "Bearer s3cr3t" } });
    }
  });

  it("sends no authorization header without a token, and nothing without a session", async () => {
    const calls = stubRuntime({});
    showSession(stubChat(), { baseUrl: "http://runtime.test", sessionId: "s1" });
    await settle();
    assert.equal(calls.length, 3);
    for (const [, init] of calls) assert.deepEqual(init, { headers: {} });
    showSession(stubChat(), { baseUrl: "http://runtime.test", sessionId: "" });
    showSession(stubChat(), { sessionId: "s1" });
    await settle();
    assert.equal(calls.length, 3);
  });

  it("reads the trees and one file on demand, and gives null for a failure", async () => {
    const calls = stubRuntime({
      "/files": { files: ["src/a.ts"] },
      "/files?root=1": {},
      "/file?path=home%2Fa%20b%26c%23d.ts": { content: "hello" },
      "/file?path=gone.ts": new Error("offline"),
    });
    const chat = stubChat();
    showSession(chat, { baseUrl: "http://runtime.test", sessionId: "s1" });
    await settle();
    assert.equal(calls.length, 3);
    const { files } = chat.session;
    assert.deepEqual(await files.list({ root: false }), ["src/a.ts"]);
    assert.equal(await files.list({ root: true }), null);
    assert.deepEqual(await files.read("home/a b&c#d.ts"), { content: "hello" });
    assert.equal(await files.read("gone.ts"), null);
  });

  it("takes updates, and settles a lost turn only on an idle context", async () => {
    stubRuntime({});
    const chat = stubChat();
    const { notify } = showSession(chat, { baseUrl: "http://runtime.test", sessionId: "s1" });
    notify({ method: "_rig/session_context", params: { status: "working", agent: "busy" } });
    assert.equal(chat.session.agent, "busy");
    assert.equal(chat.settled, 0);
    notify({ method: "_rig/git_status", params: { status: [{ path: "a.ts", status: "??" }] } });
    assert.deepEqual(chat.session.git, [{ path: "a.ts", status: "untracked" }]);
    notify({ method: "_rig/session_context", params: { status: "idle" } });
    assert.equal(chat.session.status, "idle");
    assert.equal(chat.settled, 1);
  });
});

describe("session payloads", () => {
  it("reads a context pair array and an object map the same way", () => {
    assert.deepEqual(mergeSessionContext(base, { context: [["model", "opus"]] }).context, [
      ["model", "opus"],
    ]);
    assert.deepEqual(mergeSessionContext(base, { context: { turns: 3 } }).context, [
      ["turns", "3"],
    ]);
  });

  it("keeps what a payload omits or gets wrong", () => {
    const seeded = { ...base, context: [["model", "opus"]] };
    const merged = mergeSessionContext(seeded, {
      branch: "feature/x",
      context: "nope",
      usage: { used: "a" },
    });
    assert.deepEqual(merged, { ...seeded, branch: "feature/x" });
  });

  it("maps porcelain codes to the element's statuses", () => {
    const codes = { "A ": "added", "C ": "added", " M": "modified", "D ": "deleted" };
    Object.assign(codes, { "R ": "renamed", "??": "untracked", "!!": "ignored", XY: "modified" });
    for (const [code, status] of Object.entries(codes)) {
      assert.equal(normalizeGitStatus(code), status, code);
    }
  });

  it("accepts the entries, git, and bare-array git payloads", () => {
    const entries = [{ status: "M" }, { path: "src/one.ts", status: "M" }];
    const expected = [{ path: "src/one.ts", status: "modified" }];
    assert.deepEqual(gitEntriesFrom({ entries }), expected);
    assert.deepEqual(gitEntriesFrom({ git: entries }), expected);
    assert.deepEqual(gitEntriesFrom(entries), expected);
  });

  it("reconstructs per-file text from a multi-file unified diff", () => {
    const diff = [
      "diff --git a/src/one.ts b/src/one.ts",
      "index 111..222 100644",
      "--- a/src/one.ts",
      "+++ b/src/one.ts",
      "@@ -1,2 +1,2 @@",
      " keep",
      "-old",
      "+new",
      "\\ No newline at end of file",
      "diff --git a/old.ts b/renamed.ts",
      "similarity index 100%",
      "rename from old.ts",
      "rename to renamed.ts",
    ].join("\n");
    assert.deepEqual(parseUnifiedDiff(diff), [
      { name: "src/one.ts", old: "keep\nold", new: "keep\nnew" },
      { name: "renamed.ts", old: "", new: "" },
    ]);
  });

  it("reads a structured files payload from the REST diff", () => {
    const merged = mergeRemote(base, { agent: "remote" }, null, {
      files: [{ path: "src/one.ts", oldText: "1", newText: "2" }],
    });
    assert.equal(merged.agent, "remote");
    assert.deepEqual(merged.diffs, [{ name: "src/one.ts", old: "1", new: "2" }]);
  });

  it("turns untracked names into empty diffs", () => {
    const merged = mergeRigUpdate(base, {
      sessionUpdate: "_rig/file_diff",
      diff: { diff: "", untracked: ["new.ts"] },
    });
    assert.deepEqual(merged.diffs, [{ name: "new.ts", old: "", new: "" }]);
  });

  it("returns the same object when a payload carries nothing", () => {
    assert.equal(mergeSessionContext(base, null), base);
    assert.equal(mergeRemote(base, null, null, null), base);
    assert.equal(mergeRigUpdate(base, { sessionUpdate: "_rig/file_diff", diff: "" }), base);
    assert.equal(mergeRigUpdate(base, { sessionUpdate: "_rig/unknown" }), base);
  });
});
