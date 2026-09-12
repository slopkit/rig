A Slack mention arrived.

Channel: {{payload.event.channel}}
User: {{payload.event.user}}
Text: {{payload.event.text}}
Thread ts: {{payload.event.thread_ts}}
Message ts: {{payload.event.ts}}

Reply only by calling slack.send-message.
Use the channel above.
If Thread ts is set, pass it as thread_ts; otherwise pass Message ts as thread_ts so the reply stays in this thread.
Be brief. Do not use any other tool.
