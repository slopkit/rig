# Architecture Decision Records

Accepted ADRs for SlopKit Rig. Design drafts and plans stay under [`../superpowers/`](../superpowers/).

| ADR | Title |
|---|---|
| [2026-08-30](./2026-08-30-flake-architecture-adr.md) | Flake-native composition (layers & agents as flakes) |
| [2026-09-01](./2026-09-01-root-devenv-dx-only-adr.md) | Root devenv is monorepo DX only (no agent profiles) |
| [2026-10-31](./2026-10-31-editor-acp-proxy-adr.md) | Editors drive rig agents over ACP through a stdio proxy |
| [2026-11-29](./2026-11-29-universal-address-oci-images-adr.md) | Universal addresses, OCI images, and encrypted session overlays |
| [2026-12-05](./2026-12-05-hunt-e2e-runtime-ui-adr.md) | Hunt end-to-end tests of the runtime UI run against a runtime named by environment variables |
| [2026-12-19](./2026-12-19-t3-code-box-adr.md) | A rig runner doubles as a T3 Code remote environment |
| [2026-12-19](./2026-12-19-agents-as-acp-models-adr.md) | `rig acp` offers the runner's agents as ACP models |
| [2026-12-19](./2026-12-19-jwt-tokens-secret-bags-adr.md) | Runtime tokens become encrypted JWTs that unlock per-token secret bags |
| [2026-12-27](./2026-12-27-personal-homes-adr.md) | Personal homes are a runtime feature that layers declare |
