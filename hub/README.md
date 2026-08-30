# Hub (website)

**Third product** in this monorepo — peer to [`kit/`](../kit/) (CLI) and [`runtime/`](../runtime/) (supervisor).

Human-facing registry: browse, search, publish, install one-liners for layers and agents.

| This project does | This project does not |
|---|---|
| Catalog UX + install copy | Run agent sessions |
| Talk to registry indexes | Embed Firecracker / Nix supervisor |
| Own its deployable web app | Live inside the `kit` binary |

Design: [`docs/superpowers/specs/2026-08-30-hub-design.md`](../docs/superpowers/specs/2026-08-30-hub-design.md).

App scaffold lands after that design is approved and the hub implementation plan is written. Until then this directory marks the product boundary.
