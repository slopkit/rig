// OpenCode custom tool: slack-send-message
//
// The tool name is the layer's `tools` attr key (`slack-send-message`). Posts
// with chat.postMessage. Env: SLACK_BOT_TOKEN (same bot token as eyes).
//
// A plain OpenCode 2.x tool definition: `input` is JSON Schema, `execute`
// returns the text the model sees. No npm imports.

type Input = { channel?: string; text?: string; thread_ts?: string };

export default {
  description:
    "Send a Slack message to a channel or thread via chat.postMessage. This is the only way to reply.",
  input: {
    type: "object",
    properties: {
      channel: { type: "string", description: "Slack channel ID (for example C01234567)" },
      text: { type: "string", description: "Message text (Slack mrkdwn)" },
      thread_ts: { type: "string", description: "Parent message ts to reply in a thread" },
    },
    required: ["channel", "text"],
    additionalProperties: false,
  },
  async execute(args: Input) {
    const token = process.env.SLACK_BOT_TOKEN ?? "";
    if (!token) {
      return "slack-send-message failed: SLACK_BOT_TOKEN is not set";
    }

    const channel = args.channel?.trim() ?? "";
    const text = args.text ?? "";
    const threadTs = args.thread_ts?.trim() ?? "";
    if (!channel) {
      return "slack-send-message failed: channel is required";
    }
    if (!text) {
      return "slack-send-message failed: text is required";
    }

    const payload: { channel: string; text: string; thread_ts?: string } = {
      channel,
      text,
    };
    if (threadTs) payload.thread_ts = threadTs;

    const res = await fetch("https://slack.com/api/chat.postMessage", {
      method: "POST",
      headers: {
        Authorization: `Bearer ${token}`,
        "Content-Type": "application/json; charset=utf-8",
      },
      body: JSON.stringify(payload),
    });

    let body: { ok?: boolean; error?: string; ts?: string } = {};
    try {
      body = (await res.json()) as { ok?: boolean; error?: string; ts?: string };
    } catch {
      return `slack-send-message failed: HTTP ${res.status} (non-JSON response)`;
    }

    if (!res.ok || body.ok !== true) {
      return (
        `slack-send-message failed: HTTP ${res.status}` +
        (body.ok === false
          ? ` ok=false${body.error ? ` error=${body.error}` : ""}`
          : "")
      );
    }

    return JSON.stringify({ ok: true, channel, ts: body.ts ?? null });
  },
};
