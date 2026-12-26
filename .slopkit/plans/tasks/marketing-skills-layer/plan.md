---
title: A marketing-skills layer gives an agent a product context file and a copy, SEO, structured-data and launch method
status: "status::draft"
kind: task
parent: cinetic-and-marketing-skills-layers
spec: trending-2026-12-24
source_mr_iid: 206
split_from_mr_iid: 206
mr_iid: 217
---
# A marketing-skills layer gives an agent a product context file and a copy, SEO, structured-data and launch method

**Outcome:** An agent that composes `marketing-skills` writes and reviews page copy, audits search and structured data, and plans a launch against one fixed method and a shared product context file; the layer is opt-in, pinned, adds no packages or egress of its own, and carries one mergeable `AGENTS.md` line.
**Spec:** [trending-2026-12-24/SPEC.md](../../../specs/trending-2026-12-24/SPEC.md), marketing-skills layer and Testing Decisions. Pins, hashes, skill list, licence check and the proof prompt live there and are not restated.

## Problem and evidence

Agents writing slopkit's product websites write headlines, feature copy and meta tags without a method. `unslop` covers prose quality, `impeccable` covers frontend design, and agency's `writing` layer covers specs and MR descriptions. Nothing covers page copy by page type, a technical SEO audit, structured data, site structure, citation by AI answer engines or a launch plan. The eight pinned skills share one context file, `.agents/product-marketing.md`, that the others read first, so an unattended agent can write it once from a repo's README and docs and reuse it for every later copy task.

## In scope

- An opt-in `marketing-skills` layer: composes exactly `node` for `ai-seo`'s dependency-free crawler script; pins the eight skills at the spec's rev and hash under `skills/`; no packages, hooks, MCP or egress of its own; carries one mergeable `AGENTS.md` line telling the agent to read or create `.agents/product-marketing.md` with `product-marketing` first and to treat vendor and partner tables in the references as optional.
- `agents/marketing-skills-demo` composes the layer with `opencode` and `openrouter`, sets the model to `openrouter/z-ai/glm-5.3:free`; the free model line is added to `layers/openrouter` if still absent when this task starts.
- Repo validation accepts the layer: a bundled check for compose and the eight pins, and an engine materialize check that the eight `SKILL.md` files exist and the `ai-seo` crawler script runs against a local fixture.
- One recorded proof run on the spec's marketing-skills prompt: cast committed under `docs/recordings/marketing-skills-demo.cast` and a GIF attached to the MR.

## Out of scope

- The 45 other marketingskills skills, `tools/clis/` and `tools/integrations/`, and the `.claude-plugin/` manifest.
- Egress of its own (a real audit's target domain is declared by the composing agent).
- Adding `marketing-skills` to any shipped agent; asserting upstream skill text in a check.
- The `cinetic` layer and its demo (separate task).

## Risks and unknowns

- **Free model and the proof key.** A `:free` line is rate-limited and `OPENROUTER_API_KEY` may not be in the session. If the recording cannot run, keep the layer and its checks landing and ask a human on the MR; never switch models or skip the proof.
- **Secret in the cast.** `asciinema` records every byte printed with the key exported. Check the cast for the key value before committing it; re-record if it contains it.
- **Cross-references outside the set.** The pinned skills' references point at skills that do not ship. The `AGENTS.md` line tells the agent those pointers are optional; the demo shows the method still completes without them.
- **Crawler script CLI.** Its help flag is unconfirmed; the materialize check runs it against a local fixture if `--help` is absent, so either path proves it runs offline.

## Dependencies

None. Can start immediately and runs in parallel with the `cinetic` task. The two share only the free GLM line in `layers/openrouter`: whichever merges first adds it and the second rebases onto the existing line.

## Approach

Keep this layer Markdown pins plus the one Node script and model its shape on existing pinned-skill layers. Do not vendor skill text; pin by rev and hash so `skill-src.nix` finds `skills/<skill>` upstream. Prove it with the bundled declaration check (exact compose, eight pinned skills) and an engine materialize check that runs the crawler script against a local fixture with no network.

## Acceptance criteria

- Given a materialized agent that composes `marketing-skills`, when it starts, `SKILL.md` exists for all eight pinned skills, `skills/ai-seo/scripts/check-ai-crawlers.mjs` exists, and `AGENTS.md` carries the one-line copy and audit instruction.
- Given a session composing `marketing-skills`, when `node skills/ai-seo/scripts/check-ai-crawlers.mjs` runs against a local fixture it exits 0.
- Given a session composing `marketing-skills`, it adds no egress of its own.
- Given `rig run marketing-skills-demo` with the spec's prompt, when the recording ends, it shows the skills loading, the context file, the audit findings, the rewritten hero and the JSON-LD block.
- Given the repo with `marketing-skills` landed, the workspace catalog exposes it as a bundled layer (composes exactly `node`, eight pinned skills) and repo validation accepts it alongside the engine materialize check.
- No shipped agent other than `marketing-skills-demo` composes `marketing-skills`, and no licence notice changes.

## Proof

- `bun run test:nix` log lines: `bundled-marketing-skills-layer` passes (compose exactly `node`, eight pinned skills) and the engine `marketing-skills-layer` materialize check passes, including the crawler script run against the fixture.
- The demo MR carries `docs/recordings/marketing-skills-demo.cast`, an `agg`-rendered GIF attached with a caption naming the scenario and screen, a green pipeline, and a cast free of the `OPENROUTER_API_KEY` value.

## Open decisions

None blocking.
