# kit:layer:deepseek
Default model is **DeepSeek** via OpenCode (`DEEPSEEK_API_KEY` from secretspec).
`kit shell` / attach inject that key with `--setenv` because the session uses
`--clearenv` — a missing key is DeepSeek's `Unauthorized: Authentication Fails (governor)`.
Prefer concise, unslopped prose.

Contributes `pkgs.opencode` so `opencode` is on PATH inside `kit shell` / attach.
