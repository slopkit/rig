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

- The card lock currently uses a deterministic archive SHA-256 as its SRI
  value. If the public contract requires Nix's unpacked-NAR hash specifically,
  the archive publisher and prefetch verifier should be switched to obtain
  that value from Nix.
- The existing filesystem registry path remains a flake-ref cache path; the
  dual payload implementation applies to published image cards.
