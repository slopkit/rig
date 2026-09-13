# Hub — kit registry website

> **Status: postponed.** Scaffold only under `hub/` (see [`hub/AGENTS.md`](../../../hub/AGENTS.md)).
> Tracked on [`roadmap.md`](../roadmap.md). Do not implement until promoted off the roadmap.

## Problem

`kit` can pull/push layers and agents against named registries. Humans still need a
place to **browse, search, publish, and copy install one-liners**. That surface is
not the CLI and not the runtime — it is its own product: **hub**.

## Product boundary (locked)

| Product | Is | Is not |
|---|---|---|
| **kit** | CLI / authoring / registry client | Not a website; does not host browse UX |
| **runtime** | Session lifecycle + backends + TLS API | Not a marketplace; no public catalog UI |
| **hub** | Human-facing registry website | Not an agent runner; does not embed runtime |

Hub talks to **registry backends / artifact indexes**. It does not start sessions.
Install flows point people at `kit pull …` / `kit run …` against a named registry.

## Goals (v1 slice)

- Browse **layers** and **agents** (name, description, tags, stack, digests when known).
- Detail pages with **install one-liner** (`kit pull registry/name@tag`).
- Search by name / tag / capability keywords.
- Publish entry point (authenticated later) — v1 can be “how to publish” + CLI copy.
- Docs links into kit + runtime concepts without owning those codebases.

## Non-goals (v1)

- Running agents or attaching to runtime sessions from the browser.
- Replacing the registry protocol (hub is UX + optional index API, not the only transport).
- Full OIDC / multi-tenant org billing.
- Embedding Firecracker or Nix builds in the web app.

## Approaches

1. **Static catalog site** — generate pages from monorepo `layers/` + `agents/` at build time. Fast, no backend. Weak for third-party publish and remote registries.
2. **Next.js app + catalog API** (recommended) — App Router UI; read from a registry index API (mock/local JSON first, real registry later). Publish UI can call the same API. Fits monorepo `hub/` and Vercel later.
3. **Fold browse into kit TUI only** — no website. Rejects the product split.

**Recommendation:** (2). Ship a usable browse/search/detail slice with a **local catalog fixture** (seeded from example layers/agents), then wire the same routes to a real registry index.

## Design (recommended)

### App root

`hub/` is a standalone Next.js (TypeScript, Tailwind, shadcn/ui) app.

```
hub/
  package.json
  app/                 # App Router
  components/
  lib/catalog.ts       # catalog client (fixture → remote index)
```

Root monorepo scripts may `bun run --filter hub …` but hub has its own lock/deps story as needed.

### Information architecture

| Route | Purpose |
|---|---|
| `/` | Brand + search + featured layers/agents |
| `/layers` | Layer index |
| `/layers/[name]` | Layer detail + install one-liner + depends/skills/sandbox summary |
| `/agents` | Agent index |
| `/agents/[name]` | Agent detail + stack + install |
| `/publish` | How to publish (CLI-first in v1) |
| `/docs` | Short pointers to kit/runtime docs |

### Catalog model (shared contract with kit registries)

```ts
type CatalogEntry = {
  kind: "layer" | "agent";
  name: string;
  description: string;
  tags: string[];
  registry?: string;       // named registry, e.g. "kit"
  ref?: string;            // name@tag or digest
  stack?: string[];        // agents only
  depends?: string[];      // layers
  updatedAt?: string;
};
```

`kit` registry client and hub catalog should converge on the same entry shape over time.

### Auth (v1)

- Browse: public.
- Publish: document `kit push`; optional bearer later for hub-mediated publish. No requirement to ship login in the first browse slice.

### Brand / UI

Product name **kit hub** (or **Hub**) is the hero signal. One composition home: search + featured, not a dashboard of unrelated widgets. Follow repo frontend taste rules; avoid purple-default AI chrome.

### Relationship to registries

```
authors ──kit push──► named registry ◄──kit pull── consumers
                         ▲
                         │ index / metadata
                       hub (browse / search / install copy)
```

Hub may eventually host or proxy an index; v1 can serve fixtures that mirror `layers/` + `agents/` examples.

## Success criteria (first shippable slice)

- `hub/` runs a Next.js dev server on a non-default port.
- Home, layer list/detail, agent list/detail with real example copy (not lorem).
- Install one-liners copyable.
- README explains hub alone: how to run, what it is not (not runtime).

## Open decisions (for approval)

1. Product display name: **kit hub** vs **Hub** vs something else?
2. First catalog source: **monorepo fixtures** vs live registry API stub only?
3. Deploy target later: Vercel for hub only (kit/runtime stay elsewhere) — assume yes unless told otherwise.
