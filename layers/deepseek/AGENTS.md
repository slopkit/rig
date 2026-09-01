# kit:layer:deepseek
Default model is **DeepSeek** via OpenCode. Layer `profiles.default` marks
`DEEPSEEK_API_KEY` required; `kit sessions create` / `kit shell` refuse to
start until that secret is in `.env` (or the environment). Sessions use
`--clearenv`, so kit injects required secrets with `--setenv`.
Prefer concise, unslopped prose.

Contributes `pkgs.opencode` so `opencode` is on PATH inside `kit shell` / attach.
