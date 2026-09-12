// OpenCode custom tool: slack.send-message
//
// Filename and plugin key must both be `slack.send-message`. Posts with
// chat.postMessage. Env: SLACK_BOT_TOKEN (same bot token as eyes).

import { tool } from "@opencode-ai/plugin";

export default tool({
  description:
    "Send a Slack message to a channel or thread via chat.postMessage. This is the only way to reply.",
  args: {
    channel: tool.schema.string().describe("Slack channel ID (for example C01234567)"),
    text: tool.schema.string().describe("Message text (Slack mrkdwn)"),
    thread_ts: tool.schema
      .string()
      .optional()
      .describe("Parent message ts to reply in a thread"),
  },
  async execute(args) {
    const token = process.env.SLACK_BOT_TOKEN ?? "";
    if (!token) {
      return "slack.send-message failed: SLACK_BOT_TOKEN is not set";
    }

    const channel = args.channel?.trim() ?? "";
    const text = args.text ?? "";
    const threadTs = args.thread_ts?.trim() ?? "";
    if (!channel) {
      return "slack.send-message failed: channel is required";
    }
    if (!text) {
      return "slack.send-message failed: text is required";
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
      return `slack.send-message failed: HTTP ${res.status} (non-JSON response)`;
    }

    if (!res.ok || body.ok !== true) {
      return (
        `slack.send-message failed: HTTP ${res.status}` +
        (body.ok === false
          ? ` ok=false${body.error ? ` error=${body.error}` : ""}`
          : "")
      );
    }

    return JSON.stringify({ ok: true, channel, ts: body.ts ?? null });
  },
});
