# Task 4 report

## Implemented

- Added optional `flake: { url, narHash }` metadata to artifact cards.
- Added deterministic `flake.tar.gz` creation for published layer directories.
- Validated published layer flakes for `flake.nix`, a `layer` output, and
  relative imports that escape the layer directory.
- Uploaded the composition archive beside each layer card, including the
  mirrored `latest` object for SHA/tag publishes.
- Preserved the existing package/NAR publishing and unchanged-card behavior.
- Extended layer image pulls to prefetch the card's flake archive into the Nix
  store, while leaving cards without `flake` run-pull compatible.
- Added `rig add`, which resolves a layer through the same image-card pull
  path, rejects run-only cards, and runs one `nix flake lock
  --override-input` operation without editing agent files or traversing
  dependencies.

## Verification

- `bun build src/index.ts --target bun --outdir /tmp/rig-task4-build`
- Passing: `publish-layer-root.test.ts`, `publish-all.test.ts`,
  `pull-dedup.test.ts` (25 tests).
- Existing `registry.test.ts` has two environment-sensitive failures because
  the process sees the default global repository
  `https://repo.slopkit.dev`, while those legacy assertions expect an empty
  repository list. The failures are unrelated to this change.

## Concerns

- The existing filesystem registry path remains a flake-ref cache path; the
  dual payload implementation applies to published image cards.

## Review fixes

- Replaced the TypeScript archive digest with the exact `narHash` returned by
  Nix: `nix flake archive --json` followed by `nix path-info --json`.
  Standalone layer validation now evaluates the flake's `layer` output with
  Nix instead of searching for `layer =` text.
- `rig add` now validates the input name, rejects duplicate declarations,
  writes one safe `inputs.<name>.url` declaration, then runs `nix flake lock`.
  It preserves existing inputs and does not touch agent files.
- Card archive URLs are checked before Nix receives them. Only HTTPS
  `.../layers/<name>@<tag>/flake.tar.gz` URLs, with an optional repository
  prefix, are accepted.
- Added real archive publication, Nix-lock, pull prefetch, invalid-URL,
  run-only, and `rig add` declaration tests. Focused review-fix tests pass:
  19 tests, 0 failures.
- Combined Task 4 focus run: 43 tests passed, 2 legacy `loadKitConfig`
  assertions failed because the ambient global config supplies the default
  repository; these are the same pre-existing environment-sensitive failures.

## Scoped review fixes

- Layer archives now contain one enclosing `layer/` directory. Real Nix
  prefetch accepts the generated archive, returns the same NAR hash as the
  card, and exposes a usable store path.
- Card archive validation now rejects empty-host URLs such as
  `https:///layers/name@tag/flake.tar.gz`.
- Added a real Nix prefetch test for the generated archive and coverage for
  the empty-host rejection.
- Scoped verification: 20 tests passed, 0 failed; CLI bundling passed.

## Remaining concerns

- The combined legacy registry test run still has the two ambient
  `loadKitConfig` failures documented above.
