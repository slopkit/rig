#!/usr/bin/env bash
# Nix-only composition tests — does not invoke the Bun/kit TypeScript tree.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export NIX_PATH="${NIX_PATH:-nixpkgs=flake:nixpkgs}"

echo "==> kit nix-only tests (composition without Bun/kit)"
OUT=$(nix build --impure --no-link --print-out-paths \
  -f "$ROOT/modules/agent/tests/default.nix" \
  --argstr repo "$ROOT")

echo "OK: $OUT"
cat "$OUT/results.txt"
