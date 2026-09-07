# Task 3 report

Implemented service-mode harness work delivery for runtime 0.3.14.

## Changes

- `harness.json` now accepts `mode: "service"`.
- Service mode reads `services.json`, selects the primary HTTP work service, and
  POSTs `{ conversationId, message, data? }` with the prompt protocol.
- HTTP responses map to `HarnessRunResult` and preserve service error codes.
- Existing run-mode argv delivery remains unchanged.
- Version bumped from `0.3.13` to `0.3.14`.

The implementation uses host `fetch` as specified. No curl-in-bwrap fallback was
added because the targeted test does not establish a host-loopback failure, and
the current bwrap configuration does not request network namespace isolation.

## Verification

- `bun test tests/harness-runner.test.ts` — 10 passed.
- `bun --check src/harness-runner.ts` — passed.
- `bun test` — 117 passed, 4 unrelated environment-dependent failures:
  missing `openssl`, and test fixtures expecting stale temporary bwrap paths.

## Commit

Committed as `Deliver session work over HTTP for harness mode service (0.3.14).`
