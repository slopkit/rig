---
title: Cinetic and marketing-skills rig layers
status: "status::draft"
kind: epic
spec: trending-2026-12-24
source_mr_iid: 189
split_from_mr_iid: 189
mr_iid: 206
---
# Cinetic and marketing-skills rig layers

**Outcome:** An agent that composes `cinetic` builds a Remotion product-launch film, checks every rendered frame for pops, clipped text and crowding, and renders an MP4 with no GUI. An agent that composes `marketing-skills` writes and reviews page copy, audits search and structured data, and plans a launch against one fixed method and a shared product context file. Both layers are opt-in, pinned to upstream revs, carry one mergeable `AGENTS.md` line, each has a demo agent on a free OpenRouter model with a recorded proof run, and no other shipped agent composes either layer.

**Spec:** `.slopkit/specs/trending-2026-12-24/SPEC.md` (merged, spec MR !189). It holds the pins, `npmDepsHash`, the nixpkgs attribute versions, the egress host list, the licence check, the proof prompts and the out-of-scope list. This plan does not restate them.

**Delivery shape:** the spec sized this work small to medium and called for one task per layer. A spec split opens one work item, so this is one epic whose plan holds those two tasks. The layers share only the `layers/openrouter` model entry, so they stay two independent tasks and a failed Remotion build or render cannot hold back marketing-skills.

## Problem and evidence

**cinetic.** Rig ships many products and each launch wants a short film. `layers/chromium` and `layers/agent-browser` drive pages and take screenshots, but nothing turns a product's interface into a timed, encoded video and nothing checks motion. A headless agent cannot watch a video, so a one-frame pop, a dead stop or clipped text reads as a good cut. The upstream skill ships a Remotion kit and `kit/scripts/frames.mjs`, which renders contact sheets and full-size stills the agent reads as images, and `motion` and `check` commands that measure every frame of a render and print what to fix. The skill's scripts need Node, npm packages with prebuilt Linux binaries, a Chrome headless shell, ffmpeg and a Python with numpy and opencv4; rig sessions are a `buildEnv` tree with no dynamic loader, so an `npm install` at run time cannot be made to work and the whole tree has to be built in Nix.

**marketing-skills.** Agents writing slopkit's product websites write headlines, feature copy and meta tags without a method. `unslop` covers prose quality, `impeccable` covers frontend design, and agency's `writing` layer covers specs and MR descriptions. Nothing covers page copy by page type, a technical SEO audit, structured data, site structure, citation by AI answer engines or a launch plan. The eight pinned skills share one context file, `.agents/product-marketing.md`, that the others read first, so an unattended agent can write it once from a repo's README and docs and reuse it for every later copy task.

`layers/openrouter` lists three models today and no free line, although the spec recorded `z-ai/glm-5.3:free` at zero price with tool calling in its supported parameters on 2026-12-24. The scan that picked these two layers is under Further Notes in the spec; every rejected candidate there stays rejected.

## What the epic delivers

- **`layers/cinetic`:** the two pinned cinetic skills (`cinetic` with its Remotion kit, `cinetic-studio` with its Python helpers), `compose = [ layers.node ]`, a Nix-built `node_modules` exported as `CINETIC_NODE_MODULES` and patched so the compositor and esbuild binaries run in a `buildEnv` tree, a headless Chrome shell exported as `CINETIC_BROWSER`, ffmpeg with ffprobe, a `python3` that imports numpy and cv2, egress allowed to exactly the spec's sound, music, footage and logo hosts, and a one-line mergeable `AGENTS.md` that tells the agent to create a film with `--no-install`, link or copy `$CINETIC_NODE_MODULES`, and run `frames.mjs check` before handing over a render. No `layers.chromium` or `layers.python` composition, no `uharfbuzz`.
- **`layers/marketing-skills`:** the eight pinned skills (`product-marketing`, `copywriting`, `copy-editing`, `seo-audit`, `ai-seo`, `schema`, `site-architecture`, `launch`) under `skills/`, `compose = [ layers.node ]` for `ai-seo`'s dependency-free script, no packages or egress of its own, and a one-line mergeable `AGENTS.md` telling the agent to read or create `.agents/product-marketing.md` with `product-marketing` first and to treat vendor and partner tables in the references as optional.
- **`agents/cinetic-demo` and `agents/marketing-skills-demo`:** each composes its layer with `opencode` and `openrouter` and sets the model to `openrouter/z-ai/glm-5.3:free`; the free model line lands in `layers/openrouter` with whichever task merges first.
- **Proof:** one recorded demonstration per demo agent, showing the skill loading and its output, with the cast committed under `docs/recordings/`, a GIF attached to the task MR, and the rendered MP4 (or a GIF of it) attached next to the cinetic cast.

## Out of scope

Everything under Out of Scope in the spec: `cinetic-studio`'s `lettering.py` and `kinetic.py` (they need skia-python, which nixpkgs does not package), the 45 other marketingskills skills, marketingskills `tools/clis/` and `tools/integrations/`, both repos' `.claude-plugin/` manifests, sound in the cinetic demo, and adding either layer to any shipped agent. Upstream skill text is never asserted in a check.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | A cinetic layer turns a product's UI into a checked Remotion film and an MP4 | — | An agent composing `cinetic` starts with the two pinned skills, Node, a Nix-built `node_modules` at `$CINETIC_NODE_MODULES`, a runnable Chrome headless shell at `$CINETIC_BROWSER`, ffmpeg and ffprobe, a `python3` that imports numpy and cv2, the media egress hosts, and the `AGENTS.md` line. It creates a film with `--no-install`, type-checks it, renders a still, and runs `frames.mjs motion` and `check`. `agents/cinetic-demo` records a run on the free OpenRouter model that shows the check report, the fix, and an `.mp4` path. |
| 2 | A marketing-skills layer gives an agent a product context file and a copy, SEO, structured-data and launch method | — | An agent composing `marketing-skills` starts with the eight pinned skills and the `AGENTS.md` line. From one prompt it writes `.agents/product-marketing.md`, audits the page, rewrites its hero, and adds a `SoftwareApplication` JSON-LD block. `agents/marketing-skills-demo` records a run that shows the skills loading, the context file, the audit findings, the new hero and the JSON-LD block. |

Neither task blocks the other. Whichever task lands first adds the free GLM line to `layers/openrouter` and the other rebases onto it. Task 1 also owns the `cinetic-layer` engine materialize check, and task 2 the `marketing-skills-layer` check, as described in the spec's Testing Decisions.

## Risks that shape the split

- **Prebuilt binaries in a `buildEnv`.** The Remotion compositor and esbuild ship prebuilt Linux binaries that need a dynamic loader a session tree does not have. `buildNpmPackage` with `autoPatchelfHook` is the pattern, and the task's materialized still check proves the patched binaries and the headless shell work together. If Remotion's bundler writes into a read-only store `node_modules`, task 1 copies the tree instead of linking it and the `AGENTS.md` line and check say the same.
- **The headless shell must be in the agent's closure.** A runtime copies only the agent root's closure into its own store; an env default naming a store path outside the closure resolves to a missing directory on every runner but the build host. Task 1 owns this: the playwright-driver headless shell has to reach the session through the layer's package closure, not only through the `CINETIC_BROWSER` default, and the proof checks the materialized agent.
- **skia is absent from nixpkgs.** `lettering.py` and `kinetic.py` stay out of scope; task 1's `fx_preview.py --help` check covers the cv2/numpy scripts that ship. If a demo run shows the agent needs those two scripts, report it on the MR rather than packaging skia inside the task.
- **Free model on the proof runs.** A `:free` line is rate-limited and its tool calling decides whether a recording completes; `OPENROUTER_API_KEY` comes from secretspec and may not be in a task's session. A task that cannot record on the pinned free model, or cannot see the key, keeps the layer and its checks landing and asks a human on the MR instead of skipping the proof or switching models.
- **One shared line in `layers/openrouter`.** Both tasks add `z-ai/glm-5.3:free` if it is still absent when they start. The second to merge rebases onto the existing line rather than adding a duplicate or editing the same entry.
- **The recorded cast is committed with the API key in the environment.** The demo runs with `OPENROUTER_API_KEY` exported and `asciinema` records every byte printed to the terminal. If an agent prints its environment or the key, the secret lands in `docs/recordings/` and in git history, and the GIF attached to the MR carries it visually. Each task owns this for its own recording: check the cast for the key value before committing it, and re-record instead of pushing a cast that contains it.
- **The cinetic skill downloads third-party media at run time.** The layer opens egress to a fixed list of sound, music, footage and logo hosts and the skill writes those downloads into the film project. The grant must stay exactly the spec's host list with no wildcard, and the demo turns sound off so the proof run fetches nothing. Task 1 owns the egress assertion in the layer check.

## Acceptance criteria

- Given a materialized agent that composes `cinetic`, when it starts, `skills/cinetic/SKILL.md`, `skills/cinetic/kit/scripts/frames.mjs` and `skills/cinetic-studio/SKILL.md` exist in its home and `AGENTS.md` carries the one-line film instruction.
- Given such a session, when `ffmpeg -version`, `ffprobe -version` and `python3 -c 'import numpy, cv2'` run they exit 0, when `"$CINETIC_BROWSER" --version` runs it prints a version, and `$CINETIC_BROWSER` names a path inside the runtime's store because the shell is in the agent's closure.
- Given such a session, when a film is created with `--no-install`, its `node_modules` linked or copied from `$CINETIC_NODE_MODULES`, `tsc --noEmit` passes, and `frames.mjs still` writes a non-empty image with no network.
- Given a materialized agent that composes `marketing-skills`, when it starts, `SKILL.md` exists for all eight pinned skills, `skills/ai-seo/scripts/check-ai-crawlers.mjs` exists, and `AGENTS.md` carries the one-line copy and audit instruction.
- Given a session composing `marketing-skills`, when `node skills/ai-seo/scripts/check-ai-crawlers.mjs` runs against a local fixture it exits 0.
- Given the spec's prompt to `rig run cinetic-demo`, when the recording ends, it shows the skill loading, the `frames.mjs check` report, and an `.mp4` path; the rendered film (or its GIF) is attached to the MR.
- Given the spec's prompt to `rig run marketing-skills-demo`, when the recording ends, it shows the skills loading, the context file, the audit findings, the rewritten hero and the JSON-LD block.
- Given a session composing `cinetic`, its sandbox grants the spec's media hosts and nothing outside what `layers.node` already allows; a session composing `marketing-skills` adds no egress of its own.
- Given the repo with both layers landed, the workspace catalog exposes both as bundled layers (cinetic composes exactly `node`, carries two pinned skills and both env defaults; marketing-skills composes exactly `node` and carries eight pinned skills), and the repo's validation accepts them alongside the engine's materialize checks.
- No shipped agent other than the two demos composes `cinetic` or `marketing-skills`, and no licence notice changes.

## Proof

- `bun run test:nix` logs: `bundled-cinetic-layer` (compose exactly `node`, two pinned skills, both env defaults, the spec's egress hosts) and `bundled-marketing-skills-layer` (compose exactly `node`, eight pinned skills, no egress) pass, and the engine's `cinetic-layer` and `marketing-skills-layer` materialize checks pass, including the offline `still` render and `fx_preview.py --help` for `cinetic`, and the eight `SKILL.md` files and crawler script run for `marketing-skills`.
- The materialized agent inspection for `cinetic`: `$CINETIC_BROWSER` resolves inside the store the runtime mounts, `"$CINETIC_BROWSER" --version` prints a version, and the env probes exit 0.
- Each demo MR carries `docs/recordings/<name>-demo.cast`, the `agg`-rendered GIF attached with a caption naming the scenario and screen, the cinetic MP4 (or GIF) attached next to its cast, and a green pipeline on the MR. The cast is checked for the `OPENROUTER_API_KEY` value before commit and carries none of it.

## Open decisions

None blocking the split. Whether Remotion may write into the linked `node_modules` and whether the pinned headless shell launches in the sandbox are settled inside task 1 with the materialized still check as evidence.
