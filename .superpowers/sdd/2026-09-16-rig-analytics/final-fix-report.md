# Final analytics fix report

Date: 2026-09-16

## Fixes

- The collector launcher now passes `--once`, defaults
  `COLLECTOR_ANALYTICS_INGEST_URL` to
  `https://analytics.slopkit.dev/v1/batch`, and forwards an optional write key
  from the environment or analytics config.
- Collector downloads now default to the versioned GitLab generic
  `rig/${VERSION}` package. `RIG_ANALYTICS_COLLECTOR_URL` remains an override.
- Analytics config updates replace only the `[analytics]` table and preserve
  following TOML tables.
- Session creation no longer emits fabricated `session.completed` events.
  Created and started events remain on their real boundaries.
- Session and runtime builders normalize backend, status, and version fields
  before serialization.
- Installation ID creation prints the collected-field and excluded-field
  notice once.
- Launcher, config, lifecycle, sanitization, packaging, and download regression
  tests cover the review findings.
- Product-analytics artifact tests skip when the optional `dist/` binaries and
  sidecars have not been built.

## Commits

- Rig: `7fcf5b9` (`fix: harden analytics dispatch and lifecycle`)
- Product analytics: `e6d658d` (`test: skip unavailable collector artifacts`)

## Verification

- Rig focused suites: 55 passed, 1 skipped, 0 failed.
- Product-analytics collector suites through `scripts/with-libstdcxx`: 72
  passed, 5 artifact-dependent tests skipped, 0 failed.
- `git diff --check` passed before the commits.

## Remaining concerns

- The real bundled-collector integration test remains skipped when no compiled
  collector artifact is present.
- On this NixOS host, raw `bun test collector/tests` cannot load DuckDB's native
  binding without `libstdc++.so.6`. The repository's
  `scripts/with-libstdcxx` wrapper supplies it; this is separate from the
  missing-artifact test gate.
