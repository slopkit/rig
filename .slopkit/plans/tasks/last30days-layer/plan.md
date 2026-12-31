---
title: A last30days layer answers what people said about a topic in the last 30 days
status: "status::draft"
kind: task
spec: trending-2026-12-30
source_mr_iid: 291
split_from_mr_iid: 291
mr_iid: 303
---
# A last30days layer answers what people said about a topic in the last 30 days

**Outcome:** An agent that composes `last30days` answers "what did people say about X in the last 30 days" with a cited report built from Hacker News, YouTube, Polymarket and keyless web search, with no account and no API key; it never sees the setup wizard and never downloads a run-time binary. `agents/last30days-demo` records that run on the free OpenRouter model.
**Spec:** [trending-2026-12-30/SPEC.md](../../../specs/trending-2026-12-30/SPEC.md), `layers/last30days`, OpenRouter model, Acceptance and Testing Decisions. Pins, egress hosts, the proof prompt and the licence check live there and are not restated.

## Problem and evidence

Slopkit's research, marketing and product agents can search the web (`brave-search` in agency, with a key) and read pages, but they cannot ask what people are saying now. A handful of web searches returns editorial pages months old and cannot tell a thread with 400 comments from one with 2. The spec records two live runs on 2026-12-30 with no key and no account: the engine returned 6 Hacker News stories and 3 YouTube videos and created no `~/.local/share/last30days` once `LAST30DAYS_ENGINE=python` was set; with the default engine it downloaded a prebuilt `last30days-core` binary into the user's home.

No layer in `layers/` ships a recent-discussion research skill. `mvanhorn/last30days-skill` (MIT) does, and its engine is standard-library Python 3.12+, so the layer needs only the skill pin, `yt-dlp` and `layers.python`.

## In scope

- An opt-in `last30days` layer: composes exactly `python`; ships `yt-dlp`; pins the one `last30days` skill at the spec's rev and hash; declares the spec's hosts as its own egress allow list, with no page-fetch proxy (`r.jina.ai` stays blocked); declares the spec's engine settings as non-required defaults, `LAST30DAYS_CONFIG` as a non-required file secret at `~/.config/last30days/.env` with the single-line default, and `BRAVE_API_KEY` optional; carries the one-line mergeable `AGENTS.md` instruction; ships no hook, MCP server or subagent. Composed with `python`, the session also gets python's own pypi and github egress; the layer's own list adds nothing beyond the spec's hosts.
- The layer supports `x86_64-linux` and `aarch64-linux`: the pinned engine runs under `python3` alone with no arch-specific binary, and no run writes `~/.local/share/last30days`.
- `agents/last30days-demo` composes the layer with `opencode` and `openrouter` and defaults to `openrouter/z-ai/glm-5.3:free`; no other shipped agent composes `last30days`.
- Repo validation accepts the layer: a bundled check asserts compose, the single pin, the engine-setting defaults, the file secret's path and mode, that no secret is required, and the layer's egress list (Hacker News and YouTube present; `api.scrapecreators.com`, `r.jina.ai` and `api.ht-ml.app` absent); an engine materialize check proves the skill files, the parsed secretspec TOML and an offline engine run from the pin.
- The runtime writes a file secret whose only value is its secretspec default as a regular 0600 file at session start, and keeps that name out of the session env.
- One recorded proof run on the spec's prompt: the cast committed under `docs/recordings/last30days-demo.cast` and an `agg`-rendered GIF attached to the MR.

## Out of scope

- X/Twitter, TikTok, Instagram and the other keyed social lanes; browser-cookie reads; `--publish` and the hosted API mode; the GitHub lane (`gh`, `forge`); YouTube transcripts.
- Adding `r.jina.ai` or any other page-fetch proxy host, even to improve the demo; keyless page fetches stay degraded.
- Private-individual research: people search and profiles.
- Upstream's Go MCP server, the `Stop` brief-capture hook, and the Codex/Gemini/Grok plugin manifests.
- Adding `last30days` to any shipped agent.

## Risks and unknowns

- **Hosts the engine actually calls.** The allow list comes from the engine source at the pin, not from a run with egress enforced; `youtubei.googleapis.com` is the least certain entry. Egress is enforced only on a root runtime (a non-root runtime shares the host network), so a local demo can pass while a host is missing. Check: the host list against the engine's HTTP call sites at the pin, and a proof run on a runtime that enforces the allow list when one is at hand. A denied host that is not a page-fetch proxy is added with a note in the MR; `r.jina.ai` stays blocked.
- **Reddit unreachable.** Reddit answered `HTTP 403: Blocked` to both live runs and the engine marked it unreachable and finished anyway. Keep the Reddit hosts allowed; the proof does not depend on Reddit.
- **File secret from a secretspec default.** `write_secret_files` writes only what `session_secrets_for_root` and the session's bag and create env supply, and that map comes from the layer's `.env` and the env provider. Nothing in the runtime today copies a declared default into it, and whether the secretspec crate resolves a profile default is unsettled. The new `rig-runtime-core` test covers a layer root whose only value is the default and is the gate: if it fails, giving a file secret its declared default as the lowest-precedence value is in scope, and the name must still stay out of `session_secret_env`. The spec rejects a `copies` entry, so there is no fallback: if the file-secret route cannot be made to work, that is a question for the human on the MR.
- **`github.com` is already reachable.** `layers.python` allows `github.com` and `*.githubusercontent.com`, the origin the default engine downloads `last30days-core` from, so the `LAST30DAYS_ENGINE=python` default winning at session start is what stops the download. Check: the parsed `secretspec.toml` carries the default and the offline engine run leaves no `~/.local/share/last30days/bin`.
- **Free model and the proof key.** `z-ai/glm-5.3:free` is rate-limited and `OPENROUTER_API_KEY` may be absent from the session. If the recording cannot run, land the layer and checks and ask a human on the MR (`mr_ask_human`); never switch models or add `r.jina.ai` to make the demo look better.
- **Secret in the cast.** `asciinema` records every printed byte. Check the cast for the key value before committing and re-record if it contains it.
- **Partial pin.** A skill pin that drops `references/` or `scripts/lib/` still materializes `SKILL.md`, so the materialize check runs the pinned engine offline (`--mock`) and asserts the reference and engine files exist, not only the entry script.

## Dependencies

None. Can start immediately.

## Approach

Follow the existing pinned-skill layers: `layers/cinetic` for engine settings declared as non-required secrets defaults, `layers/worktrunk` for the thin layer flake and the one mergeable `AGENTS.md` line. Declare every engine setting as a non-required secrets entry with a default so the runtime produces the values, not a file in the store. Deliver the config as a file secret because the engine refuses a symlinked `.env`; a `files` entry is a store symlink and does not work. Whether that route needs a small runtime change is the one open edge: the session-secrets test decides whether a declared default already reaches the write, and falling back to it for file secrets is in scope if not.

Prove the work where the spec names it: the bundled declaration check in the root flake, an engine materialize check that runs the pinned engine offline from the materialized home, and a `rig-runtime-core` session-secrets test for the default-only file secret. Then record the demo end to end. Rejected: shipping `last30days-core` as a package (an arch-specific binary outside the pin), a `copies` entry for the config (the spec rejects it), and allowing `r.jina.ai` so keyless web fetches work (out of scope).

## Acceptance criteria

- Given an agent that composes `last30days`, when it is materialized, its home holds `skills/last30days/SKILL.md`, 18 reference files under `skills/last30days/references/` and `skills/last30days/scripts/last30days.py`, and `AGENTS.md` carries the one-line agent-mode instruction.
- Given such a session, its egress grants the spec's Hacker News, YouTube, Polymarket, Reddit, keyless-web and Brave-API hosts and refuses `api.scrapecreators.com`, `r.jina.ai` and `api.ht-ml.app`; the layer's own allow list holds no host outside the spec's list; no secret is required.
- Given such a session with no value set in env, the token bag or create env, when the session starts, `$HOME/.config/last30days/.env` is a regular 0600 file containing `SETUP_COMPLETE=true`, and `LAST30DAYS_CONFIG` is absent from the session env.
- Given such a session with no network, when the pinned engine runs with a plan in `--mock --quick --emit=json --plan -` mode, it exits 0 with a `1.x` `schema_version` and non-empty results, and `$HOME/.local/share/last30days/bin` does not exist afterwards.
- Given the repo with the layer landed, the workspace catalog exposes it and validation accepts it; no shipped agent other than `last30days-demo` composes `last30days`, and `last30days-demo` defaults to `openrouter/z-ai/glm-5.3:free`.
- Given `rig run last30days-demo` with the spec's prompt, when the recording ends, it shows the skill loading, the engine run with a plan the model wrote, the `[HN] Found …` and `[YouTube] Found …` lines, no setup wizard, no `last30days-core` download, and a report whose claims carry links and dates; the cast is committed and its GIF is attached.

## Proof

- `bun run test:nix` (`nix flake check`): `bundled-last30days-layer` passes (compose exactly `python`, the one pin, `LAST30DAYS_ENGINE` default `python` and `LAST30DAYS_NO_STAR_PROMPT` default `1`, the file secret's path and mode, no required secret, the egress list with no forbidden host, and `last30days-demo` as the only composing agent) and the engine `last30days-layer` materialize check passes: skill files, `tomllib` parse of the generated `secretspec.toml` and `secrets/last30days.secretspec.toml` with `LAST30DAYS_CONFIG.default == "SETUP_COMPLETE=true"` and `required is False`, `secretFiles.json` mapping it to `{ file: ".config/last30days/.env", mode: "0600" }`, and the offline `--mock` run exiting 0 with non-empty results and no engine binary directory.
- `cargo test -p rig-runtime-core session_secrets`: the default-only file-secret case passes (regular 0600 file holding `SETUP_COMPLETE=true`, name absent from `session_secret_env`).
- Proof recording: the cast at `docs/recordings/last30days-demo.cast` shows the lines and report above, and the GIF rendered from it is attached to the MR; a `stat` in the session shows `~/.config/last30days/.env` is 0600 with `SETUP_COMPLETE=true` before the first turn. If the key is missing or the model is rate-limited, the MR reports the failure and asks a human instead of shipping a silent gap.
- Checked: the allow list against the engine source at the pin; any host added during the proof run is named in the MR.

## Open decisions

None blocking. Whether a secretspec default alone reaches the file secret is settled by the runtime test; if it does not, the runtime fallback is in scope and no other route is, since the spec rejects `copies`.
