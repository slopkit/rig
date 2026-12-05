# ADR: Hunt end-to-end tests of the runtime UI run against a runtime named by environment variables

**Status:** Accepted
**Date:** 2026-12-05
**Deciders:** SlopKit maintainers
**Related:** [e2e docs](../e2e.md), [Hunt](https://gitlab.techtailors.net/slopkit/hunt)

## Context

The runtime's pages (Sessions, Settings, a Session's chat) had no browser-level test: `tests/e2e/` checks the CLI and fetches the pages over HTTP. Hunt tests a deployed product through a browser and builds an Experience Map from the runs, and a deployed runtime is such a product.

## Decision

1. **`e2e/` is a Hunt suite.** One Feature and one `@smoke` Scenario: sign in with the runtime token, start a Session of the `echo` agent, chat, see the reply. Steps use `@slopkit/hunt` from the slopkit/hunt npm registry.
2. **The runtime under test is an Observed Environment named by `RIG_RUNTIME_URL` and `RIG_RUNTIME_TOKEN`.** Never committed. The same suite runs against a local, preview or production runtime.
3. **`scripts/test-e2e.sh` starts a local runtime when no URL is given.** It uses a private data directory and a random token, and makes `echo` a pulled agent with `rig agent export` and `rig agent import`, because the Sessions page starts only pulled or cataloged agents.
4. **The browser runs with `--disable-web-security`** until the UI kit's host allows Hunt's `traceparent` and `baggage` headers or Hunt scopes them per origin.
5. **Not in CI, not in `nix flake check`.** A review deploy's token is not exposed to other jobs.

## Consequences

- A person's path through the UI is checked on every runtime we can reach, and its Screens feed Hunt's Experience Map.
- The Scenario depends on the scripted `echo` agent, so it needs no LLM or secrets.
- The Baseline of screenshots is the Reference Environment's; the suite commits none.
- The disabled web security hides CORS problems in the runtime's own pages. Revisit with item 4.
