// Eyes handler — react to a Slack app_mention with the eyes emoji.
//
// The supervisor spawns `bun <handler>` with the webhook envelope on stdin:
//   { headers, query, payload, body }
// where `payload.event` carries the Slack event fields. A raw Slack body
// (top-level `event`) is also accepted so this file stays runnable from a
// `curl | bun eyes.ts` smoke without the runtime wrapper.
//
// Env: SLACK_BOT_TOKEN (Bearer) — provided by secretspec on the supervisor.
// Exit 1 if Slack's `ok` is false so the failure is observable in logs.

const token = process.env.SLACK_BOT_TOKEN ?? "";
if (!token) {
  console.error("eyes: SLACK_BOT_TOKEN is not set");
  process.exit(1);
}

let stdin = "";
for await (const chunk of process.stdin) stdin += chunk.toString();

let envelope: any = {};
try {
  envelope = stdin ? JSON.parse(stdin) : {};
} catch (err) {
  console.error("eyes: invalid JSON on stdin", err);
  process.exit(1);
}

// Accept either the runtime envelope ({ payload: { event: … } }) or a raw
// Slack body ({ event: … }). The spec says stdin is the webhook JSON, so the
// event fields are read from whichever shape arrives.
const event =
  (envelope?.payload?.event ?? envelope?.event ?? null) as
    | { channel?: string; ts?: string; [k: string]: unknown }
    | null;

if (!event || !event.channel || !event.ts) {
  console.error("eyes: missing event.channel or event.ts");
  process.exit(1);
}

const res = await fetch("https://slack.com/api/reactions.add", {
  method: "POST",
  headers: {
    Authorization: `Bearer ${token}`,
    "Content-Type": "application/json; charset=utf-8",
  },
  body: JSON.stringify({
    channel: event.channel,
    timestamp: event.ts,
    name: "eyes",
  }),
});

let body: any = {};
try {
  body = await res.json();
} catch {
  // Non-JSON response — treat as failure.
}

if (!res.ok || body.ok !== true) {
  console.error(
    `eyes: reactions.add failed: HTTP ${res.status}` +
      (body.ok === false ? ` ok=false${body.error ? ` error=${body.error}` : ""}` : ""),
  );
  process.exit(1);
}
