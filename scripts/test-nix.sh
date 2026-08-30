#!/usr/bin/env bash
# Nix-only composition tests via flake checks (no Bun/kit required).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "==> nix flake check (kit composition without Bun)"
nix flake check -L

echo "==> sample agent build"
OUT=$(nix build --no-link --print-out-paths ./agents/devops#default)
echo "OK devops: $OUT"
test -f "$OUT/mcp.json"
test -f "$OUT/skills/gitlab/SKILL.md"
