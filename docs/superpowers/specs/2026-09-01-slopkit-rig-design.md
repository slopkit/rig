# Design: SlopKit Rig

**Date:** 2026-09-01

## Product

This monorepo is **SlopKit Rig** — compose, push, and run layered agents. The CLI
is `rig`. Nix flake outputs (`kitLayers`, `kitAgent`, `evalKit`, `kitCatalog`)
stay the composition contract so existing layer/agent flakes keep working.

## Color

SlopKit family tokens on slopkit.dev: indigo/purple (brand + Clown), orange
(Roast), cyan (Hurl), emerald (Agency). **Rig is lime** `#84cc16` / `#4d7c0f`.

## Catalog website

Published `index.html` (repo home) and agent/layer cards follow:

- **Layout / type** of [slopkit.dev](https://slopkit.dev/) — `page-shell`, SK
  mark, Bricolage Grotesque, dark `#0a0c10` surfaces, project-card grid.
- **Components** of [clown.slopkit.dev](https://clown.slopkit.dev/index.html) —
  `slopkit-ui.css` + `@slopkit/` importmap from `https://ui.slopkit.dev/`,
  `vk-stat` / `vk-card` / `vk-badge` / `vk-button`. Primary tokens overridden to
  Rig lime.

Canonical image URL remains `https://host/agents/name@tag`. The catalog file is
always `index.html` at the repo root.

## CLI / paths

| Old | New |
|---|---|
| `kit` | `rig` |
| `kit/` | `rig/` |
| `kit.toml` | `rig.toml` (still reads `kit.toml` if present) |
| `~/.config/kit` | `~/.config/rig` |
| `KIT_*` env | `RIG_*` (falls back to `KIT_*`) |
