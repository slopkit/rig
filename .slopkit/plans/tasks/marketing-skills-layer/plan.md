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

**Outcome:** An agent that composes `marketing-skills` writes and reviews page copy, audits search and structured data, and plans a launch against one fixed method and a shared product context file (`.agents/product-marketing.md`). The layer is opt-in, pins the eight skills, composes exactly `node`, adds no packages or egress of its own, and carries one mergeable `AGENTS.md` line; `agents/marketing-skills-demo` records a run on the free OpenRouter model.
**Spec:** [trending-2026-12-24/SPEC.md](../../../specs/trending-2026-12-24/SPEC.md), the `layers/marketing-skills`, OpenRouter model and Testing Decisions items. Pins, hash, skill list, licence check and the proof prompt live there and are not restated.

## Problem and evidence

Agents writing slopkit's product websites write headlines, feature copy and meta tags without a method. `unslop` covers prose quality, `impeccable` covers frontend design, and agency's `writing` layer covers specs and MR descriptions. Nothing covers page copy by page type, a technical SEO audit, structured data, site architecture, citation by AI answer engines or a launch plan.

The scan recorded in the spec on 2026-12-24 found `coreyhaines31/marketingskills` (MIT) shipping eight skills for exactly those jobs, 704 KB together, at the rev and hash the spec pins. Its skills read one context file, `.agents/product-marketing.md`, before asking a question, so an unattended agent can write that file once from a repo's README and docs and reuse it for every later copy task. On this branch `layers/openrouter` lists three models and no free `z-ai/glm-5.3:free` line, so the demo agent cannot point at the model the spec chose.

## In scope

- An opt-in `marketing-skills` layer: composes exactly `node` (for `ai-seo`'s dependency-free crawler script); pins the eight skills at the spec's rev and hash under `skills/`; declares no packages, hooks, MCP, secrets or egress of its own; carries a mergeable `AGENTS.md` line telling the agent to read or create `.agents/product-marketing.md` with `product-marketing` first and to treat vendor and partner tables in the references as optional.
- `agents/marketing-skills-demo`: composes the layer with `opencode` and `openrouter` and defaults to `openrouter/z-ai/glm-5.3:free`. If that line is still absent from `layers/openrouter` when the task starts, this task adds it.
- Repo validation accepts the layer: the workspace catalog exposes it, a bundled check proves its composition and its eight pins, and the engine materialize check proves the eight `SKILL.md` files exist in a materialized home and the `ai-seo` crawler script runs offline against a local fixture.
- One recorded run on the spec's prompt: the cast is committed under `docs/recordings/marketing-skills-demo.cast` and an `agg`-rendered GIF is attached to the MR.

## Out of scope

- The 45 other marketingskills skills, `tools/clis/`, `tools/integrations/` and the `.claude-plugin/` manifests.
- Vendoring or editing upstream skill text; asserting upstream skill text in any check.
- Egress of its own. An audit of a live page needs the target domain, and the agent composing this layer for real work declares it.
- Adding `marketing-skills` to any shipped agent.
- The `cinetic` layer and its demo.

## Risks and unknowns

- **Offline crawler run.** The spec describes `check-ai-crawlers.mjs` as taking a URL, and it is unknown whether it accepts a file path, a localhost URL or only a live host. A check that silently skips the run proves nothing. Check: in the materialized session, run the script against a local fixture (a localhost server or a directory argument, whichever the script accepts) with no network and require exit 0. Fallback: if the script cannot run against localhost or a file, assert that `node --check` parses it and report the gap on the MR. Never add egress or open the check to the network to make it pass.
- **Free model availability and the proof key.** `z-ai/glm-5.3:free` was listed at zero price on 2026-12-24; free lines get rate-limited and can disappear, and the session may not carry `OPENROUTER_API_KEY`. Check: the recording run shows a 404, 429 or auth failure. Fallback: a missing key or a failed run keeps the layer and its checks landing and asks a human on the MR with `mr_ask_human`; a vanished model is reported on the MR and a human decides. Never switch models or skip the proof.
- **Secret in the recording.** `asciinema` records every byte printed while `OPENROUTER_API_KEY` is exported, so a cast or GIF carrying the key lands in git history. Check: search the cast for the key value before commit. Fallback: re-record instead of committing it.
- **Cross-references outside the pinned set.** The pinned references point at skills that do not ship (`programmatic-seo`, `emails`, `offers`, `marketing-ideas`, `ads`) as "see also" lines. The `AGENTS.md` line marks them optional; the demo prompt names only skills in the set. If the demo stalls on such a pointer, the fix belongs in the `AGENTS.md` wording, not in an added pin.
- **No egress by default refuses a live audit.** Because the layer grants nothing, `seo-audit` or `ai-seo` against a public domain is refused until the composing agent declares that domain. That is the intended boundary. Check: the bundled check reads the layer's own egress list as empty, and the sandbox denies an undeclared domain in the materialized session. Do not add a host, domain or wildcard to make a demo pass; the demo works on `/workspace/site/index.html` and the local fixture.
- **One shared line in `layers/openrouter`.** The `cinetic` task adds the same free GLM line if it lands first. Check: after rebasing, the model is listed once; drop a duplicate rather than editing the other entry.

## Dependencies

None blocking; this task starts immediately and runs in parallel with the `cinetic` task. The only shared edit is the free GLM line in `layers/openrouter`: whichever task merges first adds it and the other rebases onto it. `layers.node` already exists and supplies node and its own network allowlist.

## Approach

Markdown pins plus one Node script, no engine change. Model the layer on existing GitHub-pinned skill layers (`unslop`, `worktrunk`): eight skill entries carrying the spec's repo, rev and hash, `compose = [ layers.node ]`, and a mergeable `AGENTS.md`. The skill source lookup resolves `skills/<name>` inside the fetched repo, so the eight entries share one fetch and one rev/hash pair; bump them together.

Validation goes where existing layers prove themselves: a `bundled-marketing-skills-layer` check in the root `bundledChecks` asserts compose is exactly `node`, the eight skill entries match the spec's names, repo, rev and skill, and the layer declares no egress of its own; the engine materialize check composes base with `node` and the layer and checks the eight `SKILL.md` files and the offline crawler run. The demo agent follows an existing `opencode` + `openrouter` agent and sets its default model at the agent level. Rejected: vendoring the skill directories into the layer or adding a second fetch path, and adding an egress allowance so an audit can hit a live site.

## Acceptance criteria

- Given a materialized agent composing `marketing-skills`, `skills/<name>/SKILL.md` exists for all eight pinned names, `skills/ai-seo/scripts/check-ai-crawlers.mjs` exists, and `AGENTS.md` carries the copy-and-audit line naming `.agents/product-marketing.md`, `product-marketing` first, and vendor and partner tables as optional.
- Given a session composing `marketing-skills` and a page served locally, running the `ai-seo` crawler check against that local fixture finishes and exits 0 with no network.
- Given a session composing only `base`, `node` and `marketing-skills`, its network allowlist is exactly `node`'s (no host, domain or wildcard added), and an audit against an undeclared public domain is refused by the sandbox.
- Given the repo with the layer landed, the workspace catalog exposes `marketing-skills` as a bundled layer with eight pinned skills and compose exactly `node`, and repo validation accepts it alongside the engine materialize check.
- Given the repo, `agents/marketing-skills-demo` composes `marketing-skills`, `opencode` and `openrouter`, defaults to `openrouter/z-ai/glm-5.3:free`, and `layers/openrouter` lists that model once.
- Given the spec's prompt to `rig run marketing-skills-demo`, the recording shows the skills loading, `.agents/product-marketing.md` written, the audit findings, the rewritten hero and the JSON-LD block.
- No shipped agent other than `marketing-skills-demo` composes `marketing-skills`, and no licence notice changes.

## Proof

- `bun run test:nix` log lines: `bundled-marketing-skills-layer` passes (compose exactly `node`, eight pins, no own egress) and the engine `marketing-skills-layer` materialize check passes, including the offline crawler run against the fixture. Paste those lines.
- Materialized agent inspection: the eight `SKILL.md` paths and the `ai-seo` script path in the materialized home, and the composed network allowlist equal to `node`'s.
- Demo MR carries `docs/recordings/marketing-skills-demo.cast` (a search of the cast for the `OPENROUTER_API_KEY` value returns nothing), the `agg`-rendered GIF attached with a caption naming the scenario and screen, and a green pipeline.
- The recording itself shows the five behaviours in the demo acceptance criterion.

## Open decisions

None blocking. Whether the crawler script accepts a local fixture is settled inside the task with the materialize check, and a fallback records the gap on the MR.
