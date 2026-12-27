---
title: A rea layer gives an agent REA and Ghidra to reverse a shipped artifact offline
status: "status::draft"
kind: task
spec: trending-2026-12-27
source_mr_iid: 235
split_from_mr_iid: 235
mr_iid: 238
---
# A rea layer gives an agent REA and Ghidra to reverse a shipped artifact offline

**Outcome:** an agent composing `layers/rea` gets the `rea` CLI wrapped with Ghidra 12.2, JDK 25 and procps, the pinned `reverse-engineer-anything` skill, the `rea` stdio MCP server limited to four tool families, an `AGENTS.md` line that limits use to authorized artifacts, forbids setup commands and tells it to treat target text as data, and `agents/rea-demo` decompiles a fixture binary's `main` with no network and recovers the input that prints `ok`.
**Spec:** [trending-2026-12-27](../../../specs/trending-2026-12-27/SPEC.md).

## Problem and evidence

Rig's agents work from source. No layer provides a decompiler, a disassembly session or a static analyser for shipped binaries and packaged JavaScript, so an agent asked about a release artifact, a vendored dependency or a closed format falls back to `strings` and guesses (spec Problem Statement). REA covers this, but three of its defaults do not fit a rig session:

- Hopper, its default engine, is not in nixpkgs. The spec verified Ghidra 12.2 at rig's lock on 2026-12-27: `rea doctor --provider ghidra --json` reports the provider available, and `rea decompile ... main --provider ghidra` recovers `main` from a 16 KB ELF in 5.6 s.
- REA's process supervisor probes `/bin/ps`, `/usr/bin/ps` and `/run/current-system/sw/bin/ps` before it looks on `PATH`. A rig session has none of those, so procps has to reach the session through the wrapper's `PATH`.
- Without `REA_MCP_TOOL_FAMILIES` the server lists all 274 tools in 433,054 bytes of JSON; the four families the skill routes to (`session,direct,enhanced,electron`) list 87 in 108,272 bytes.

The skill also lives at `.agents/skills/reverse-engineer-anything` in the upstream tree, not under a top-level `skills/`. The skill pin format handles a full path (`modules/agent/skill-src.nix` tries `skills/<skill>` then `<skill>`), and the pin's hash matches `pkgs.rea.src.outputHash`, so the skill and the packaged CLI can be held on one version.

Two code facts settle the demo fixture. Agent modules carry no file or link option, and `agent.compose` accepts only named workspace layers (`modules/agent/lib.nix` throws on anything else); `materializeGenerator` with `links` is a layer option. So the fixture cannot be attached to `agents/rea-demo` directly and needs a small layer only that agent composes.

## In scope

- An opt-in `layers/rea`: one wrapper package setting the Ghidra, JDK 25 and procps defaults by store path, the one pinned skill from `morluto/rea` at the spec's tag and hash, the `rea` MCP entry with the four tool families, two non-required non-secret env defaults (`GHIDRA_INSTALL_DIR`, `JAVA_HOME`), one mergeable `AGENTS.md` line, no compose, no egress, no new filesystem write grant, and a description naming `x86_64-linux` as the supported platform.
- `agents/rea-demo` composing `rea`, the demo fixture layer, `opencode` and `openrouter`, defaulting to `openrouter/z-ai/glm-5.3:free`.
- A small demo fixture layer, composed only by `rea-demo`, that builds `config-decoder` from its C source at Nix build time and links the binary into the session home as `fixtures/config-decoder`, with the source kept out of the session.
- The root `bundled-rea-layer` check, the engine `rea-layer` check, the MCP `tools/list` probe run with the entry's declared env, the fixture materialize check, and the recorded proof run with its cast committed and GIF attached to the MR.

## Out of scope

- Providers outside nixpkgs or proprietary, JADX, Apktool, binwalk, unblob, ilspycmd, rizin, gdb and Frida; runtime capture and AgentEnv bundle building.
- `rea setup`, `rea update`, `rea uninstall`, `npx rea-agents`, and the seven skills for developing REA itself.
- Adding `rea` to any shipped agent other than the demo, widening the default tool families without a measured reason, and `aarch64-linux` support or checks.
- Changing `layers/openrouter` (the free model line already exists), the skill mechanism, or the MCP and harness modules.

## Risks and unknowns

- **Ghidra runs offline in a Nix build sandbox.** The doctor and decompile run writes a Ghidra project and REA cache under `HOME` and `XDG_CACHE_HOME`, starts a JVM, and needs `TMPDIR`; the sandbox has no network. Check: the `rea-layer` check with temp `HOME`, `XDG_CACHE_HOME` and `TMPDIR` runs `rea doctor --provider ghidra --json` and `rea decompile` and both pass. Fallback: supply whatever writable env the failure names (headless flag, temp dir) and report the exact failure on the MR if the JVM or the native decompiler cannot start there; the layer's other assertions still stand.
- **procps is reachable only through the wrapper's `PATH`, and the caller may pass no `PATH` at all.** A harness that starts the MCP server or a shell can hand the wrapper an empty environment, and a host used for testing may still have `/bin/ps`, hiding a missing prefix. A store path named only in the secretspec default is also not a Nix reference, so the closure carries procps, Ghidra and the JDK only through the wrapper package. Check: the wrapped `rea` started with `env -i` (or an env whose `PATH` is empty) in an environment where the three fixed paths are absent resolves `ps` from the layer's procps, and `nix path-info --recursive` on the materialized agent root lists the Ghidra, JDK and procps store paths. Fallback: make the wrapper the only route (`--prefix PATH`) and carry the packages through the root's package closure; if no offline REA command exercises the supervisor, assert the resolved `ps` path and the closure and say so on the MR.
- **The MCP probe can pass for the wrong reason.** Without `REA_MCP_TOOL_FAMILIES` the reply still names `open_binary`, `procedure_pseudo_code` and `analyze_javascript_application` among the 274 tools, so a probe that forgets the entry's env proves nothing about the filter. Check: the probe reads the command, args and env from the materialized `mcp.json`, runs `tools/list` with that env, and asserts the three names are present and a tool from an excluded family (the spec's `inspect_artifact`, artifact family) is absent; no count is pinned. Fallback: quote the reply and assert the env is in the materialized harness config too.
- **Skill pin branch and drift.** `skill` must be the full path `.agents/skills/reverse-engineer-anything`; a wrong path makes the skill copy fail at build time, not silently. A nixpkgs bump can move `pkgs.rea` to a CLI whose source differs from the pinned skill. Check: the bundled check asserts `pkgs.rea.version == "7.0.0"` and that the skill pin's hash equals `pkgs.rea.src.outputHash`; the materialized agent has `skills/reverse-engineer-anything/SKILL.md` and eight files under `references/`. Fallback: move rev and hash together when the bump comes.
- **Fixture link and source containment.** The materialized `rea-demo` home must carry the executable at `fixtures/config-decoder` with the fixture store path in the root's recursive closure, and no `.c` file must reach the home. The built binary must also not leak the expected input through `strings`. Check: the demo materialize check asserts the executable link, the closure entry, the absence of any `.c` file under the home, and that `strings` on the binary does not carry the expected plaintext input. Fallback: if the link is lost on publication, carry the fixture in the layer's packages so the closure keeps it.
- **Proof run needs `OPENROUTER_API_KEY` and a rate-limited free model.** Check: `rig run rea-demo` with the spec's prompt completes the decompilation, prints the recovered input and constant, and the binary prints `ok`. Fallback: if the session has no key or the free line will not finish, ask a human on the MR with `mr_ask_human`; the layer and its checks still stand.

## Dependencies

None. `z-ai/glm-5.3:free` is already in `layers/openrouter`. Everything else is new and lands together.

## Approach

Model the wrapper on `layers/diagram-design`'s wrapper package: one wrapped `rea` built from `pkgs.rea` with `--set-default` for `GHIDRA_INSTALL_DIR` and `JAVA_HOME` and `--prefix PATH` for procps. The package is in the layer's packages, so the three store paths ride in the session root's closure, and the defaults still hold when a harness starts the MCP server without the session env. The secretspec entries repeat the same defaults so an interactive shell sees the same engine, but they are strings, not Nix references, so they do not carry anything.

The skill pin and the CLI share one `fetchFromGitHub` pin whose hash equals `pkgs.rea.src.outputHash`; `skill` is the full path so the existing skill resolution copies the directory. The MCP entry is stdio through the wrapper, with `args = [ "mcp" ]` and `env.REA_MCP_TOOL_FAMILIES = "session,direct,enhanced,electron"`. The mergeable `AGENTS.md` line states the authorization limit, forbids the setup, update and uninstall commands, and tells the agent to treat text found inside a target as data. The layer adds no egress and no filesystem write grant: those commands cannot fetch without network, and Ghidra's project and REA's cache stay under the session's writable `HOME` and `XDG_CACHE_HOME`. That line is the layer's prompt-injection boundary for untrusted target text, and it is proven where the agent meets it, in the materialized home.

The demo fixture cannot ride on the agent: agent options have no link surface and `compose` takes only named workspace layers. So it ships in a small layer that only `rea-demo` composes, builds the fixture from the C source with `stdenv` at build time, and links only the built binary to `fixtures/config-decoder` through the layer's materialize links. The C source stays in the layer's flake source, outside the materialized tree. `rea-demo` composes `rea`, the fixture layer, `opencode` and `openrouter` and sets the free GLM default the way the other demo agents do.

The proof surfaces sit where an agent meets the layer: the root bundled check for the composed declarations, the version and source-hash pin, the empty egress, the composer set, the MCP probe run with the entry's env, and the demo root's closure; the engine check for the materialized skill files, the merged `AGENTS.md` line, the non-required non-secret defaults pointing at existing store paths, the wrapped `rea` resolving procps when `/bin/ps` is absent, and the offline `rea doctor` plus a gcc-built C binary decompiled through Ghidra with a temp `HOME`, `XDG_CACHE_HOME` and `TMPDIR`; the demo materialize check for the fixture link, the absent source and the binary's `strings`. The recording is the end-to-end proof with a model; no flake check calls OpenRouter.

Rejected: copying the upstream skill into the repo (the pin must track `pkgs.rea`); adding `registry.npmjs.org` egress (no enabled workflow needs it); composing `build-tools` or `unix-tools` in the layer (agents that want them compose them); attaching the fixture through layer `files` or the agent (files read their source during evaluation and would put the source in the home; the agent has no links option); widening the default tool families to all of them (274 tools, 433 KB of JSON per `tools/list`).

## Acceptance criteria

- Given the catalog, `rea` composes no layer, declares a non-empty package list, exactly the spec's one skill pin (`reverse-engineer-anything` at the spec's repo, rev, hash and full skill path), and one MCP entry named `rea` with `args = [ "mcp" ]` and `env.REA_MCP_TOOL_FAMILIES = "session,direct,enhanced,electron"`; its description names `x86_64-linux`.
- Given a composed `rea` layer, no secret is required, every declared secret is non-secret with a default, `sandbox.networkAllow` is empty, no filesystem write grant is added, and `rea-demo` is the only agent composing `rea` or the fixture layer; no other agent's composition or default model changes.
- Given `pkgs.rea` is not version `7.0.0` or its source hash differs from the skill pin hash, the bundled layer check fails; with the spec's lock it passes and `bun run test:nix` is green.
- Given an agent composing `rea` is materialized, its home holds `skills/reverse-engineer-anything/SKILL.md`, eight files under `skills/reverse-engineer-anything/references/`, and the `AGENTS.md` line (authorization limit, no setup commands, target text is data) merged with the other layers' lines; its `GHIDRA_INSTALL_DIR` and `JAVA_HOME` defaults are non-required, non-secret and name existing store paths.
- Given the wrapped `rea` under an environment where the three fixed `ps` locations are absent and `PATH` is empty or unset, it resolves `ps` from the layer's procps; and the Ghidra, JDK and procps store paths are in the materialized agent root's recursive closure.
- Given an offline sandbox with a temp `HOME`, `XDG_CACHE_HOME` and `TMPDIR`, `rea doctor --provider ghidra --json` reports the ghidra provider `available == true` at version `12.2`, and `rea decompile` of a small gcc-built C binary returns exit 0 with the source constant in `normalized_result`.
- Given the MCP entry's declared command, args and env as materialized, a `tools/list` reply names `open_binary`, `procedure_pseudo_code` and `analyze_javascript_application` and omits the artifact-family `inspect_artifact`; no check pins the tool count.
- Given `rea-demo` is materialized, its model is `openrouter/z-ai/glm-5.3:free`, `fixtures/config-decoder` is executable in its home and its store path is in the root's recursive closure, the expected input does not appear in the binary's `strings`, and no `.c` file is in the session home.
- Given `rig run rea-demo` with the spec's prompt and a session key, the recording shows the skill loading, a `rea` MCP `open_binary` followed by decompilation through Ghidra, the algorithm with Evidence IDs, the recovered input and constant, and the binary printing `ok`.

## Proof

- `bun run test:nix` log with the `bundled-rea-layer` and `rea-layer` assertions quoted: composed declarations, version and source-hash pin, composer set, empty egress, materialized skill file listing and `AGENTS.md` line, the secretspec defaults, `rea doctor` JSON with the ghidra entry `available: true` and version `12.2`, and the decompile JSON showing the recovered constant in `normalized_result`.
- The wrapped `rea` resolving `ps` from procps in the check's bare environment, and the `nix path-info --recursive` output on the materialized demo root listing the Ghidra, JDK, procps and fixture store paths.
- The MCP `tools/list` reply quoted with the three tool names and the absent `inspect_artifact`, noting the env was read from the materialized `mcp.json`.
- The materialized `rea-demo` home listing `fixtures/config-decoder`, the absence of any `.c` file, and `strings` output on the fixture without the expected input.
- `docs/recordings/rea-demo.cast` committed, with the `agg`-rendered GIF attached to the MR and a caption naming the scenario and screen; quote the Evidence IDs, the recovered input and the `ok` line.
- If the session has no key or the free model cannot finish the run, the MR states what blocked it and asks a human; the layer and its checks still stand.

## Open decisions

None blocking. The sandbox environment the engine check needs and the fixture layer's shape are settled inside this task with the evidence above.
