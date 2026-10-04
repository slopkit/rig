import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const serverRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const srcDir = process.env.FLUE_AGENT_SERVER_SRC ?? join(serverRoot, "src");
const { describeError } = await import(
  pathToFileURL(join(srcDir, "describe-error.mjs")).href
);

test("describeError includes the AgentRunError settlement cause, not the stack", () => {
  const error = new Error(
    "[flue] Agent run failed (submission sub_01M27JX5NKTGXKMWFMHYED03SN).",
  );
  error.name = "AgentRunError";
  error.cause = {
    type: "operation_failed",
    message: "The model provider returned 401 Unauthorized",
    details: "invalid api key",
  };
  const text = describeError(error);
  assert.match(text, /Agent run failed \(submission sub_01M27JX5NKTGXKMWFMHYED03SN\)/);
  assert.match(text, /operation_failed/);
  assert.match(text, /401 Unauthorized/);
  assert.match(text, /invalid api key/);
  assert.doesNotMatch(text, /nix\/store/);
  assert.doesNotMatch(text, /at awaitSettledReply/);
});

test("describeError surfaces a FlueError's type and details", () => {
  const error = new Error("Request is malformed.");
  error.type = "invalid_request";
  error.details =
    "The agent requires creation data matching its initialData schema: expected string for projectId.";
  const text = describeError(error);
  assert.match(text, /Request is malformed\./);
  assert.match(text, /invalid_request/);
  assert.match(text, /expected string for projectId/);
});
