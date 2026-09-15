# Final review fix report

Date: 2026-09-16
Branch: `feat/workspace-layer-compose`
Starting point: `9f062db`
Implementation commits: `afbe6a8`, `b702549`

## Result

All branch-caused Critical and Important final-review findings were fixed.

1. `rig.lib.workspace` now obtains implicit `base` from the Rig umbrella's
   public `layers.base` module. The umbrella still exposes raw layer modules,
   standalone layer flakes still expose one `layer`, `pkgsCross` outputs remain,
   and generated artifacts retain `compose.json`.
2. Workspace evaluation adapts the friendly generated agent body
   (`{ name; description; compose; }`) into the engine's `agent.*` module.
   A fresh `rig new workspace` + layer + agent fixture now evaluates and builds.
3. Layer evaluation carries real source directories. Production publishing now
   archives the actual workspace layer source and always writes archive/card
   flake metadata. The publish test uses the real `layers/unslop` workspace
   source and production evaluator/archive implementation.
4. `rig add` now performs the image-pull side effects: archive prefetch from
   `pullImage`, NAR realization, and SQLite card/unit recording. Input names are
   always quoted, including `git-ssh`. `flake.nix` and `flake.lock` are restored
   after Nix resolution or lock failure. A real generated archive is locked with
   `nix flake update <name>`.
5. Inspect accepts prefixed and caller-relative directories, absolute
   directories, and direct `default.nix` files. Explicit paths evaluate that
   module through a Nix-side workspace function and do not require a catalog
   name match.
6. Every non-reserved workspace flake input must expose a valid `layer`; inputs
   are no longer silently ignored.
7. `evalLayer`, `evalAgent`, build preflight, and targeted inspect now evaluate
   quoted single-target outputs. Focused evaluations complete in about
   0.5–0.8 seconds here; the explicit full catalog remains available and took
   about 2.7 seconds.
8. The self-contained OpenCode layer exposes a Nix materialize generator from
   its own tree. Models, skills, hooks, tools, tool permissions, plugins, and
   tool source files are generated from composed entities.
9. Nix checks again cover OpenCode, services, triggers and trigger errors,
   secretGuard, enterable roots, differing-file conflicts, and identical-file
   deduplication, using compose terminology.
10. Cards/catalogs now use `compose`, the obsolete `rig workspace init` surface
    was removed, current architecture/spec references were updated, runtime
    fixtures use `compose.json`, and the runtime version was bumped to `0.4.24`.

## TDD evidence

Observed regressions before implementation:

- Friendly generated agent failed with `The option 'compose' does not exist`.
- Targeted layer/agent tests exceeded the normal 5-second timeout at about
  10.7 seconds each.
- Add tests showed missing realization/SQLite recording, unquoted input attrs,
  and declarations left after lock or Nix-resolution failures.
- Explicit inspect paths required catalog entries and rejected `layers/lol`.
- OpenCode materialization omitted `opencode.json`, hooks, tools, and links.
- Cards omitted the new `compose` field.
- The real Nix add check rejected the deprecated `flake lock --update-input`
  command, leading to the supported single-input `flake update` command.

Each regression was then rerun green in its focused suite.

## Verification

- `bun run test:nix`: pass. All 15 flake checks and the representative devops
  agent build passed.
- Final branch-focused Bun suite: 60 pass, 0 fail, 285 assertions.
- Fresh generated workspace suite: 8 pass, including real Nix evaluation and
  `.#agents-writer` build.
- Real publish archive/card test: pass.
- Real add archive/lock test: pass.
- Real inspect checks:
  - `inspect ./layers/git-ssh`
  - `inspect ./git-ssh` from `layers/`
  - `inspect agents/devops/default.nix`
- `git diff --check`: pass.
- `bun run test:rig`: 428 pass, 3 environment/fixture failures.
- Repository-wide `bun test`: 749 pass, 12 environment/fixture failures.

The excluded failures are not caused by this branch: user-global repository
configuration changes two empty-config expectations; host resolver/CA overlays
change one exact bwrap argv fixture; and the repository-wide run lacks fixture
dependencies or generated artifacts for OpenSSL, runtime TLS/transcript tests,
and Flue server module tests. No production workaround or global timeout
increase was added.

## Residual concerns

- `nix flake check` warns that custom outputs such as `layers`, `rig`, and
  `cross` are unknown to the generic flake checker. Those outputs are deliberate
  public Rig contracts and all their checks pass.
- The environment-only full-suite fixture failures remain for their owning
  setup work; they do not mask the branch-focused regressions above.

## Final-review follow-up, 2026-09-16

- `rig.lib.workspace` now rejects an external flake input named `base` with
  `flake input 'base' is reserved for rig.layers.base`. This prevents an input
  from replacing the mandatory Rig base module.
- Added the focused `workspace-rejects-base-input` Nix check. It failed before
  the validation change and passed after it.
- Updated the pulled-agent card fixture in
  `rig/tests/cli/session-runtime.test.ts` from the removed `stack` field to the
  public `compose` field. No compatibility alias was added.

Verification:

- `nix build -L .#checks.x86_64-linux.workspace-rejects-base-input`: pass.
- Focused pulled-agent session test: 1 pass, 0 fail.
- `bun test rig/tests/cli/session-runtime.test.ts`: 6 pass, 0 fail.
- `bun run test:nix`: pass, including 16 flake checks and the sample devops
  agent build.
- `git diff --check`: pass.

Concerns:

- No scoped concerns. The existing flake-check warnings for custom outputs and
  the omitted incompatible `aarch64-linux` checks remain unchanged.
