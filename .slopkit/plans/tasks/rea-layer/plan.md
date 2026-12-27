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

**Outcome:** an agent composing `layers/rea` gets the `rea` CLI wrapped with Ghidra 12.2, JDK 25 and procps, the pinned `reverse-engineer-anything` skill, the `rea` stdio MCP server limited to four tool families, an `AGENTS.md` line that limits use to authorized artifacts and forbids setup commands, and `agents/rea-demo` decompiles a fixture binary's `main` with no network and recovers the input that prints `ok`.
**Spec:** [trending-2026-12-27](../../../specs/trending-2026-12-27/SPEC.md).

## Problem and evidence

Rig's agents work from source. No layer provides a decompiler, a disassembly session or a static analyser for shipped binaries and packaged JavaScript, so an agent asked about a release artifact, a vendored dependency or a closed format falls back to `strings` and guesses (spec Problem Statement). REA covers this, but its default engine Hopper is not in nixpkgs, and the CLI shells out to a process supervisor through fixed `/bin/ps` paths that a rig session does not have.

The spec records the verified engine at rig's nixpkgs lock on 2026-12-27: `rea doctor --provider ghidra --json` reports the Ghidra provider available at 12.2, `rea decompile ... main --provider ghidra` recovers `main` from a 16 KB ELF in 5.6 s, and `rea mcp` lists 87 tools with `REA_MCP_TOOL_FAMILIES=session,direct,enhanced,electron` against 274 unfiltered. The skill pin matches the tag nixpkgs builds `pkgs.rea` from, so the skill and the CLI move together.

## In scope

- An opt-in `layers/rea` with a `rea` wrapper package that sets the Ghidra, JDK 25 and procps defaults store-path-wise, one pinned skill from `morluto/rea` at the spec's tag and hash, the `rea` MCP entry with the four tool families, two non-required non-secret env defaults (`GHIDRA_INSTALL_DIR`, `JAVA_HOME`), one mergeable `AGENTS.md` line, no compose, no egress, and a description naming `x86_64-linux` as the supported platform.
- `agents/rea-demo` composing `rea`, `opencode` and `openrouter`, defaulting to `openrouter/z-ai/glm-5.3:free`, with a built `config-decoder` fixture linked into the session home and its C source kept out of the session.
- The root `bundled-rea-layer` check, the engine `rea-layer` materialize and offline decompile check, the MCP `tools/list` probe, and the recorded proof run with its cast committed and GIF attached to the MR.

## Out of scope

- Providers outside nixpkgs or proprietary, JADX, Apktool, binwalk, unblob, ilspycmd, rizin, gdb and Frida; runtime capture and AgentEnv bundle building.
- `rea setup`, `rea update`, `rea uninstall`, `npx rea-agents`, and the seven skills for developing REA itself.
- Adding `rea` to any shipped agent, widening the default tool families without a measured reason, and `aarch64-linux` support or checks.

## Risks and unknowns

- **Ghidra runs offline in a Nix build sandbox.** The engine check writes a Ghidra project and REA cache under `HOME` and `XDG_CACHE_HOME`, and the sandbox has no network. Check: the `rea-layer` check with a temp `HOME` and `XDG_CACHE_HOME` runs `rea doctor --provider ghidra --json` and `rea decompile` and both pass. Fallback: adjust the sandbox env (headless flag, writable temp dir) and report the exact failure on the MR if the JVM or decompiler cannot start there.
- **procps on `PATH` is the only supervisor route in a session.** REA probes `/bin/ps`, `/usr/bin/ps` and `/run/current-system/sw/bin/ps` first and uses `PATH` only when all are missing; a wrapper that merely names procps in text does not carry it to a session or in the closure. Check: the wrapped `rea` resolves `ps` from the layer's procps on a host with those paths absent, and the materialized agent's recursive closure contains the Ghidra, JDK and procps paths. Fallback: make the wrapper's `PATH` prefix the only route and carry the packages through the root's package closure.
- **Skill directory is not at a top-level `skills/` path at the pinned tag.** `modules/agent/skill-src.nix` takes its second branch for a full path under `.agents/skills/reverse-engineer-anything`; a wrong branch fetches nothing. Check: a materialized agent has `skills/reverse-engineer-anything/SKILL.md` and eight files under `references/`. Fallback: fix the pin entry before touching the skill mechanism.
- **Skill pin and packaged CLI drift.** A nixpkgs bump can move `pkgs.rea` to a skill version older than the skill describes tools the server lacks. Check: the bundled check asserts `pkgs.rea.version == "7.0.0"`, so the bump fails until the pin moves with it. Fallback: move the rev and hash together.
- **Fixture delivery into the session home.** The demo fixture must appear as `fixtures/config-decoder` through store links without the C source. Check: the materialized `rea-demo` home contains the executable and no `.c` file. Fallback: the small `layers/rea-demo-fixture` that only `rea-demo` composes.
- **Proof run needs `OPENROUTER_API_KEY` and a rate-limited free model.** Check: `rig run rea-demo` with the spec's prompt completes the decompilation, prints the recovered input and constant, and the binary prints `ok`. Fallback: if the session has no key or the free line will not finish, ask a human on the MR with `mr_ask_human`; the layer and its checks still stand.

## Dependencies

None. `z-ai/glm-5.3:free` is already in `layers/openrouter`. Everything else is new and lands together.

## Approach

Model the wrapper on `layers/diagram-design`'s wrapper package: one `makeWrapper` package carrying `pkgs.rea` with the Ghidra, JDK 25 and procps defaults, so the store paths ride in the session root's closure and still hold when a harness starts MCP without the session env. The skill pin and the CLI share one `fetchFromGitHub` pin whose hash matches `pkgs.rea.src.outputHash`. The MCP entry is stdio through the wrapper and carries the four-family env; the `AGENTS.md` line is mergeable and limits use to authorized artifacts and forbids the setup commands. No compose and no egress: REA bundles its own Node and every enabled workflow reads local files.

The demo agent follows the other demo agents and carries the fixture built with `pkgs.stdenv` and linked into the home, with the binary's `strings` output hiding the expected input so the decompiled code is the evidence. The checks sit where the spec puts them: root `bundledChecks` for the composed declarations and version pin, the engine's `checks` for the materialized home, the offline `rea doctor` and decompile, and the probe that feeds MCP JSON-RPC on the declared command, args and env. The recording is the end-to-end proof with a model; no flake check calls OpenRouter.

Rejected: copying the upstream skill into the repo (the pin must track `pkgs.rea`); adding `registry.npmjs.org` egress (no enabled workflow needs it); composing `build-tools` or `unix-tools` in the layer (agents that want them compose them).

## Acceptance criteria

- Given the catalog, `rea` composes no layer, declares a non-empty package list, exactly the spec's one skill pin (`reverse-engineer-anything` at the spec's repo, rev and hash), and one MCP entry named `rea` with `args = [ "mcp" ]` and `env.REA_MCP_TOOL_FAMILIES = "session,direct,enhanced,electron"`; its description names `x86_64-linux`.
- Given a composed `rea` layer, no secret is required, `sandbox.networkAllow` is empty, and `rea-demo` is the only agent composing it.
- Given `pkgs.rea` is not version `7.0.0`, the bundled layer check fails; with the spec's lock it passes and `bun run test:nix` is green.
- Given an agent composing `rea` is materialized, its home holds `skills/reverse-engineer-anything/SKILL.md`, eight files under `skills/reverse-engineer-anything/references/`, and the merged `AGENTS.md` line; its `GHIDRA_INSTALL_DIR` and `JAVA_HOME` defaults are non-required and non-secret.
- Given the wrapped `rea` on a host without `/bin/ps`, it finds `ps` from the layer's procps, and the Ghidra, JDK and procps store paths are in the agent root's recursive closure.
- Given an offline sandbox with a temp `HOME` and `XDG_CACHE_HOME`, `rea doctor --provider ghidra --json` reports the ghidra provider `available == true`, and `rea decompile` of a small gcc-built C binary returns exit 0 with the source constant in `normalized_result`.
- Given the MCP entry's declared command, args and env, a `tools/list` reply names `open_binary`, `procedure_pseudo_code` and `analyze_javascript_application`; no check pins the tool count.
- Given `rea-demo` is materialized, its model is `openrouter/z-ai/glm-5.3:free`, `fixtures/config-decoder` is executable in its home, and its C source is absent from the session.
- Given `rig run rea-demo` with the spec's prompt and a session key, the recording shows the skill loading, a `rea` MCP `open_binary` followed by decompilation through Ghidra, the algorithm with Evidence IDs, the recovered input and constant, and the binary printing `ok`.

## Proof

- `bun run test:nix` log with the `bundled-rea-layer` assertions (compose, packages, skill pin, version, MCP args and env, no required secret, empty egress, only `rea-demo` composing it) and the `rea-layer` check output: materialized skill files, `rea doctor` JSON with the ghidra entry `available: true`, and the decompile JSON showing the recovered constant.
- The MCP `tools/list` reply quoted with the three tool names; the materialized `rea-demo` home listing the fixture and the `AGENTS.md` line.
- `docs/recordings/rea-demo.cast` committed, with the `agg`-rendered GIF attached to the MR and a caption naming the scenario and screen; quote the Evidence IDs, the recovered input and the `ok` line.
- If the session has no key or the free model cannot finish the run, the MR states what blocked it and asks a human; the layer and its checks still stand.

## Open decisions

None blocking. Fixture delivery (agent store links or a small fixture layer) and any sandbox environment the engine check needs are settled inside the task with the evidence above.
