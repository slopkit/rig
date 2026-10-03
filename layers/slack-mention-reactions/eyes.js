// Eyes handler — react to a Slack app_mention with the eyes emoji.
//
// Runs under QuickJS (`qjs`) inside the session sandbox. The runtime writes the
// webhook envelope to stdin as JSON:
//   { headers, query, payload, body }
// where `payload.event` carries the Slack event fields. A raw Slack body
// (top-level `event`) is also accepted.
//
// Env: SLACK_BOT_TOKEN (Bearer) — from the agent's secretspec.
import * as std from "std";

const token = std.getenv("SLACK_BOT_TOKEN") || "";
if (!token) {
  std.err.puts("eyes: SLACK_BOT_TOKEN is not set\n");
  std.exit(1);
}

let stdin = "";
try {
  stdin = std.in.readAsString();
} catch (e) {
  stdin = "";
}

let envelope = {};
try {
  envelope = stdin ? JSON.parse(stdin) : {};
} catch (err) {
  std.err.puts("eyes: invalid JSON on stdin\n");
  std.exit(1);
}

const event =
  (envelope.payload && envelope.payload.event) || envelope.event || {};
const channel = event.channel;
const ts = event.ts;
if (!channel || !ts) {
  std.err.puts("eyes: missing channel/ts\n");
  std.exit(1);
}

const body = JSON.stringify({ channel, name: "eyes", timestamp: ts });
let out;
try {
  out = std.urlGet("https://slack.com/api/reactions.add", {
    method: "POST",
    headers: {
      "content-type": "application/json; charset=utf-8",
      authorization: `Bearer ${token}`,
    },
    body,
  });
} catch (e) {
  std.err.puts("eyes: request failed: " + e + "\n");
  std.exit(1);
}

const parsed = JSON.parse(out);
if (!parsed.ok) {
  std.err.puts("eyes: slack error " + (parsed.error || "unknown") + "\n");
  std.exit(1);
}
