#!/usr/bin/env bash
# A layer that lives in another repository, loaded the way its users load it:
# as a flake input on that repository, `git+…?dir=rig/layers/<layer>`. Products
# keep their layers like this, so a change here that breaks this test breaks
# them, and they would only see it when they next update rig.
#
# tests/outside-layer has the product, with its layer, workspace and agent, and
# another project that takes the layer from it. Both get rig from this checkout.
#
# Needs nix, git and jq.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT

cp -r "$root/tests/outside-layer/." "$work"
for repo in product consumer; do
  git -C "$work/$repo" init -q
  git -C "$work/$repo" add -A
  git -C "$work/$repo" -c user.name=test -c user.email=test@example.com -c commit.gpgsign=false \
    commit -q -m "fixture"
done

# A CI checkout is shallow.
rig="git+file://$root?shallow=1"
product="git+file://$work/product"

nix() {
  command nix --extra-experimental-features 'nix-command flakes' "$@"
}
build() { # flake, attribute, overrides...
  local flake="$1" attribute="$2"
  shift 2
  nix build --no-link --print-out-paths --no-write-lock-file "$flake#$attribute" \
    --override-input rig "$rig" "$@"
}
in_product() {
  build "$product?dir=rig" "$1" --override-input git "$rig&dir=layers/git" \
    --override-input deepseek "$rig&dir=layers/deepseek"
}
in_consumer() { # attribute, where the layer comes from
  build "git+file://$work/consumer" "$1" --override-input parrot "$2"
}

echo "the product's own workspace"
agent="$(in_product agents-parrot)"
agent_root="$(in_product agents-parrot-root)"

has() { # file, jq condition
  jq -e "$2" "$agent/$1" >/dev/null || {
    echo "FAIL: $1: $2" >&2
    jq . "$agent/$1" >&2
    exit 1
  }
}
same() { # what, expected, actual
  [ "$2" = "$3" ] || {
    echo "FAIL: $1: expected $2, got $3" >&2
    exit 1
  }
}

same "the package, built from the product's source" "parrot: hello" "$("$agent/packages/bin/parrot" hello)"
has compose.json '.compose == ["base", "deepseek", "git", "parrot"]'
has services.json '.services.parrot | .command == ["parrot", "serve"] and .ready.tcp == "127.0.0.1:7399"
  and .env == { PARROT_LISTEN: "127.0.0.1:7399", PARROT_NAME: "Polly" }'
has mcp.json '.mcpServers.parrot | .command == "parrot" and .args == ["mcp"]'
has trigger-providers.json '.providers.parrot.auth.hmac.timestamp == { header: "x-parrot-timestamp", toleranceSeconds: 300 }
  and .providers.parrot.kinds.squawk.dedup.header == "x-parrot-signature"'
has harness/parrot/model.json '.default == "deepseek/deepseek-v4-flash" and .providers == ["deepseek"]'
grep -q 'says it back' "$agent/AGENTS.md"
grep -q 'has to be said back' "$agent/skills/parrot/SKILL.md"
grep -q '^PARROT_WEBHOOK_SECRET = .*required = true' "$agent/secrets/parrot.secretspec.toml"

echo "another project, with the layer from the product's repository"
layer="$product?dir=rig/layers/parrot"
same "the agent" "$agent" "$(in_consumer agent "$layer")"
same "the session root" "$agent_root" "$(in_consumer agent-root "$layer")"
in_consumer layer-root "$layer" >/dev/null

echo "the same project, with the layer as rig publish archives it"
consumer=("git+file://$work/consumer" --no-write-lock-file
  --override-input rig "$rig" --override-input parrot "$layer")
dir="$(nix eval --raw "${consumer[0]}#catalog.dir" "${consumer[@]:1}")"
# Nix from 2.35 names a flake source without copying it to the store. `rig
# publish` copies it with this command too.
nix flake archive "${consumer[@]}"
cp -r "$dir" "$work/archive"
same "the agent" "$agent" "$(in_consumer agent "path:$work/archive")"

echo "ok"
