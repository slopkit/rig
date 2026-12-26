---
title: A cinetic layer turns a product's UI into a checked Remotion film and an MP4
status: "status::draft"
kind: task
parent: cinetic-and-marketing-skills-layers
spec: trending-2026-12-24
source_mr_iid: 206
split_from_mr_iid: 206
mr_iid: 216
---
# A cinetic layer turns a product's UI into a checked Remotion film and an MP4

**Outcome:** An agent that composes `cinetic` builds a Remotion product-launch film with no GUI, checks every rendered frame with the skill's own tools, and renders an MP4; the layer carries the toolchain those tools call and opens egress only to the spec's media hosts.
**Spec:** [trending-2026-12-24/SPEC.md](../../../specs/trending-2026-12-24/SPEC.md), cinetic layer and Testing Decisions. Pins, `npmDepsHash`, nixpkgs attributes, egress hosts, licence check and the proof prompt live there and are not restated.

## Problem and evidence

Rig ships many products and each launch wants a short film. `layers/chromium` and `layers/agent-browser` drive pages and take screenshots, but nothing turns a product's interface into a timed, encoded video and nothing checks motion. A headless agent cannot watch a video, so a one-frame pop, a dead stop or clipped text reads as a good cut. The upstream `cinetic` skill ships a Remotion kit, `frames.mjs` still and contact-sheet renders the agent reads as images, and `motion`/`check` commands that measure every frame and print what to fix. Its scripts need Node, prebuilt Linux binaries from npm, a headless Chrome shell, ffmpeg and a Python with numpy and opencv4; rig sessions are a `buildEnv` tree with no dynamic loader, so `npm install` at run time cannot work and the tree has to be built in Nix.

## In scope

- An opt-in `cinetic` layer: composes exactly `node`; pins `cinetic` and `cinetic-studio` at the spec's rev and hash; builds the kit's `node_modules` in Nix against the spec's `npmDepsHash` so the Remotion compositor and esbuild binaries run in a session tree; exports it as `CINETIC_NODE_MODULES` and the headless Chrome shell as `CINETIC_BROWSER` (non-required defaults like `layers/hunt` declares `HUNT_SDK`); ships ffmpeg with ffprobe and a `python3` that imports numpy and cv2; grants egress to exactly the spec's media hosts; carries one mergeable `AGENTS.md` line telling the agent to create films with `--no-install`, link or copy `$CINETIC_NODE_MODULES`, and run `frames.mjs check` before handing over a render.
- The headless shell reaches the session through the layer's package closure, not only through the env default, so a runtime that copies only the agent root's closure still has it.
- `agents/cinetic-demo` composes the layer with `opencode` and `openrouter`, sets the model to `openrouter/z-ai/glm-5.3:free`; the free model line is added to `layers/openrouter` if still absent when this task starts.
- Repo validation accepts the layer: a bundled check for compose, pins, env defaults and exact egress list, and an engine materialize check covering the offline still render, `frames.mjs still`, `tsc --noEmit` and `fx_preview.py --help`.
- One recorded proof run on the spec's cinetic prompt: cast committed under `docs/recordings/cinetic-demo.cast`, GIF attached to the MR, rendered MP4 (or a GIF of it) attached next to the cast.

## Out of scope

- `cinetic-studio`'s `lettering.py` and `kinetic.py` and packaging skia-python or `uharfbuzz`.
- Composing `layers.chromium` or `layers.python`.
- Sound in the demo run.
- Adding `cinetic` to any shipped agent; the `.claude-plugin/` manifest; asserting upstream skill text in a check.
- The `marketing-skills` layer and its demo (separate task).

## Risks and unknowns

- **Prebuilt binaries in a `buildEnv`.** The Remotion compositor and esbuild need a dynamic loader a session tree lacks. The offline `still` check in the materialize check exposes a missing patch or loader. Fallback: if Remotion's bundler writes into a read-only store `node_modules`, copy the tree instead of linking it in the `AGENTS.md` line and the check.
- **Headless shell outside the agent's closure.** An env default naming a store path outside the agent root's closure resolves to a missing directory on every runner but the build host. The proof inspects the materialized agent's recursive closure for the path `$CINETIC_BROWSER` names and runs it. Fallback: carry the browsers store in the layer's package closure.
- **Free model and the proof key.** A `:free` line is rate-limited and `OPENROUTER_API_KEY` may not be in the session. If the recording cannot run, keep the layer and its checks landing and ask a human on the MR; never switch models or skip the proof.
- **Secret in the cast.** `asciinema` records every byte printed with the key exported. Check the cast for the key value before committing it; re-record if it contains it.
- **Egress drift.** The skill downloads third-party media at run time. The layer check asserts the exact host list with no wildcard; the demo turns sound off so the proof fetches nothing.

## Dependencies

None. Can start immediately and runs in parallel with the `marketing-skills` task. The two share only the free GLM line in `layers/openrouter`: whichever merges first adds it and the second rebases onto the existing line.

## Approach

Build the kit's `node_modules` with `buildNpmPackage` and `autoPatchelfHook` following `layers/flue` and `nix/t3code.nix`, so the binary patching stays in Nix and the CLI never merges or copies files. Pin the headless shell from nixpkgs' playwright-driver with only Chromium enabled per the spec. Model the layer's shape on existing pinned-skill layers and keep the prose rules in the one mergeable `AGENTS.md` line. Prove the chain with the bundled declaration check plus an engine materialize check that runs the scripts offline; do not assert upstream text.

## Acceptance criteria

- Given a materialized agent that composes `cinetic`, when it starts, `skills/cinetic/SKILL.md`, `skills/cinetic/kit/scripts/frames.mjs` and `skills/cinetic-studio/SKILL.md` exist in its home and `AGENTS.md` carries the one-line film instruction.
- Given such a session, when `ffmpeg -version`, `ffprobe -version` and `python3 -c 'import numpy, cv2'` run they exit 0, and `"$CINETIC_BROWSER" --version` prints a version from a path inside the runtime's store.
- Given such a session, when a film is created with `--no-install`, its `node_modules` linked or copied from `$CINETIC_NODE_MODULES`, `tsc --noEmit` passes and `frames.mjs still` writes a non-empty image with no network.
- Given a session composing `cinetic`, its sandbox grants the spec's media hosts and nothing outside what `layers.node` already allows.
- Given `rig run cinetic-demo` with the spec's prompt, when the recording ends, it shows the skill loading, the `frames.mjs motion` and `check` report, the fix, and an `.mp4` path; the rendered film (or its GIF) is attached to the MR.
- Given the repo with `cinetic` landed, the workspace catalog exposes it as a bundled layer (composes exactly `node`, two pinned skills, both env defaults) and repo validation accepts it alongside the engine materialize check.
- No shipped agent other than `cinetic-demo` composes `cinetic`, and no licence notice changes.

## Proof

- `bun run test:nix` log lines: `bundled-cinetic-layer` passes (compose, two pinned skills, env defaults, exact egress hosts) and the engine `cinetic-layer` materialize check passes, including the offline `still` render and `fx_preview.py --help`.
- The materialized agent inspection: `$CINETIC_BROWSER` resolves inside the store the runtime mounts, `"$CINETIC_BROWSER" --version` prints a version, and the env probes exit 0.
- The demo MR carries `docs/recordings/cinetic-demo.cast`, an `agg`-rendered GIF attached with a caption naming the scenario and screen, the rendered MP4 (or GIF) next to it, a green pipeline, and a cast free of the `OPENROUTER_API_KEY` value.

## Open decisions

None blocking. Whether Remotion may write into the linked `node_modules` and whether the pinned headless shell launches in the sandbox are settled inside this task with the materialized still check as evidence.
