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
- The headless shell resolves and launches in a session root built from the layer alone and in one built for an agent that composes it. The session root links only `/bin`, `/usr`, `/lib` and `/etc` (plus a package's declared `sessionRootLinks`), so the browser store has to be referenced through one of those paths, not only named by the env default string.
- `agents/cinetic-demo` composes the layer with `opencode` and `openrouter`, sets the model to `openrouter/z-ai/glm-5.3:free`; the free model line is added to `layers/openrouter` if still absent when this task starts.
- Repo validation accepts the layer: a bundled check for compose, pins, env defaults and exact egress list, and an engine materialize check covering the offline still render, `frames.mjs still`, `tsc --noEmit` and `fx_preview.py --help`.
- ~~One recorded proof run on the spec's cinetic prompt: cast committed under `docs/recordings/cinetic-demo.cast`, GIF attached to the MR, rendered MP4 (or a GIF of it) attached next to the cast.~~ **Recording skipped (waived 2026-12-27).** Every attempt on `openrouter/z-ai/glm-5.3:free` failed with OpenRouter HTTP 429 (`Provider returned error`, upstream provider overloaded). No cast, GIF or MP4 is committed, and no run with a real model has been shown; `agents/cinetic-demo` stays so a recording can be made when the model is reachable, and the passing checks are the proof for this task.

## Out of scope

- `cinetic-studio`'s `lettering.py` and `kinetic.py` and packaging skia-python or `uharfbuzz`.
- Composing `layers.chromium` or `layers.python`.
- Sound in the demo run.
- Adding `cinetic` to any shipped agent; the `.claude-plugin/` manifest; asserting upstream skill text in a check.
- The `marketing-skills` layer and its demo (separate task).

## Risks and unknowns

- **Prebuilt binaries in a `buildEnv`.** The Remotion compositor and esbuild need a dynamic loader a session tree lacks, and disabling npm lifecycle scripts for the offline build can leave esbuild's platform binary unlinked. The offline `still` check in the materialize check exposes both: it fails while starting esbuild or the compositor if a patch, loader or binary is missing. Fallback: run the one install step the platform package needs inside the Nix build or patch the binary. If Remotion's bundler writes into a read-only store `node_modules`, the `AGENTS.md` line and the check copy the tree instead of linking it.
- **Headless shell outside the session root's closure.** The session root is a `buildEnv` that links only `/bin`, `/usr`, `/lib` and `/etc` (and whatever a package declares in `sessionRootLinks`), so a browser store that contributes only a top-level directory can drop out of the root derivation's closure and be absent on a runner that copied only the closure. The check builds the layer's and an agent's session root and proves the store path `$CINETIC_BROWSER` names is in that closure and runs there. Fallback: expose the shell under a path the session root links, the way `layers/fhs-loader` declares `/lib64`.
- **Headless shell cannot start in the build or session sandbox.** Chrome's own sandbox needs user namespaces, which a Nix build sandbox and a bwrap session may deny; the failure reads like a missing binary or the wrong Playwright revision. The materialize `still` check and the demo run expose it. Before changing the pin or the browser set, the check separates launch denial from a missing or mispatched binary; fallback: pass the sandbox flag Chrome needs through the layer's browser launch path.
- **Free model and the proof key.** A `:free` line is rate-limited and `OPENROUTER_API_KEY` may not be in the session. If the recording cannot run, keep the layer and its checks landing and ask a human on the MR; never switch models or skip the proof. The owner waived the recording on 2026-12-27 after every attempt on `openrouter/z-ai/glm-5.3:free` failed with OpenRouter HTTP 429 (`Provider returned error`, upstream provider overloaded); the layer and checks land without the cast, GIF or MP4.
- **Secret in the cast.** `asciinema` records every byte printed with the key exported. Check the cast for the key value before committing it; re-record if it contains it. No cast is committed in this MR.
- **Egress drift.** The skill downloads third-party media at run time. The layer check asserts the exact host list with no wildcard; the demo turns sound off so the proof fetches nothing.

## Dependencies

None. Can start immediately and runs in parallel with the `marketing-skills` task. The two share only the free GLM line in `layers/openrouter`: whichever merges first adds it and the second rebases onto the existing line.

## Approach

Build the kit's `node_modules` with `buildNpmPackage` and `autoPatchelfHook` following `layers/flue` and `nix/t3code.nix`, so the binary patching stays in Nix and the CLI never merges or copies files. Pin the headless shell from nixpkgs' playwright-driver with only Chromium enabled per the spec, and wire it into the session root through a linked path so the layer's and the agent's session-root derivations reference it. Model the layer's shape on existing pinned-skill layers and keep the prose rules in the one mergeable `AGENTS.md` line. Prove the chain with the bundled declaration check plus an engine materialize check that builds the session root the runtime uses and runs the environment probes and the scripts offline, with a writable temporary home; do not assert upstream text. If the still check shows the browser needs a sandbox flag, settle it in the layer before the demo run.

## Acceptance criteria

- Given a materialized agent that composes `cinetic`, when it starts, `skills/cinetic/SKILL.md`, `skills/cinetic/kit/scripts/frames.mjs` and `skills/cinetic-studio/SKILL.md` exist in its home and `AGENTS.md` carries the one-line film instruction.
- Given such a session, when `ffmpeg -version`, `ffprobe -version` and `python3 -c 'import numpy, cv2'` run they exit 0, and `"$CINETIC_BROWSER" --version` prints a version from a path inside the session's store closure, for an agent session and for a layer-only session root.
- Given such a session, when a film is created with `--no-install`, its `node_modules` linked or copied from `$CINETIC_NODE_MODULES`, `tsc --noEmit` passes and `frames.mjs still` writes a non-empty image with no network.
- Given a session composing `cinetic`, its sandbox grants the spec's media hosts and denies domains outside that list and what `layers.node` already allows.
- ~~Given `rig run cinetic-demo` with the spec's prompt, when the recording ends, it shows the skill loading, the `frames.mjs motion` and `check` report, the fix, and an `.mp4` path; the rendered film (or its GIF) is attached to the MR.~~ **Recording skipped (waived 2026-12-27):** no run with a real model has been shown because `openrouter/z-ai/glm-5.3:free` returned OpenRouter HTTP 429 (`Provider returned error`) on every attempt. `agents/cinetic-demo` stays so the proof can be recorded later; the passing checks are the proof for this MR.
- Given the repo with `cinetic` landed, the workspace catalog exposes it as a bundled layer (composes exactly `node`, two pinned skills, both env defaults) and repo validation accepts it alongside the engine materialize check.
- No shipped agent other than `cinetic-demo` composes `cinetic`, and no licence notice changes.

## Proof

- `bun run test:nix` log lines: `bundled-cinetic-layer` passes (compose exactly `node`, packages non-empty, two pinned skills with repo and rev, env defaults, exact egress hosts with no wildcard) and the engine `cinetic-layer` materialize check passes: the env probes, `"$CINETIC_BROWSER" --version`, `new-film.mjs --no-install`, `tsc --noEmit`, the offline `still` render writing a non-empty image, and `fx_preview.py --help`.
- Session-root evidence: the session root derived from `layers.cinetic` alone and from an agent composing it lists the store path `$CINETIC_BROWSER` names in its closure (`nix-store -qR` on the root), and the shell runs from there. The check records a launch flag if the sandbox needs one.
- Recording skipped (waived 2026-12-27): `rig run cinetic-demo` started and reached OpenRouter, but `openrouter/z-ai/glm-5.3:free` returned HTTP 429 (`Provider returned error`, upstream provider overloaded) on every completed attempt. No cast, GIF or MP4 is committed and no run with a real model has been shown. The passing `bundled-cinetic-layer` and `cinetic-layer` checks are the proof for this MR; `agents/cinetic-demo` stays so the proof can be recorded once the model is reachable.

## Open decisions

None blocking. Whether Remotion may write into the linked `node_modules`, how the headless shell and the kit's `node_modules` reach the session root's linked paths, and whether it launches in the sandbox are settled inside this task with the materialized still check as evidence. The recorded proof is waived as recorded above.
