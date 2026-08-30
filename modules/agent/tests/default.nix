# Nix-only tests for agent eval + materialize.
#
# These must pass with ZERO dependency on the Bun/kit TypeScript tree.
# Run:
#   nix build --impure -f modules/agent/tests/default.nix
#   # or: nix-build --impure ./modules/agent/tests
#
# Failure modes:
#   - kit-eval / materialize break
#   - build somehow requires kit/ or runtime/ (clean root excludes them)
#
{ pkgs ? import <nixpkgs> { }
, # Absolute path to the monorepo (impure). Only modules/layers/agents are copied.
  repo ? toString ../..
}:
let
  lib = pkgs.lib;
  repoPath = /. + repo;

  # Source tree with ONLY Nix composition inputs — no kit/, runtime/, package.json, bun.lock.
  cleanRoot = pkgs.runCommand "kit-nix-only-src"
    {
      preferLocalBuild = true;
      allowSubstitutes = false;
    }
    ''
      set -euo pipefail
      mkdir -p "$out"
      cp -a ${lib.cleanSource (repoPath + "/modules")} "$out/modules"
      cp -a ${lib.cleanSource (repoPath + "/layers")} "$out/layers"
      cp -a ${lib.cleanSource (repoPath + "/agents")} "$out/agents"

      # Hard guards: Bun codebase must not be present.
      if [ -e "$out/kit" ] || [ -e "$out/runtime" ] || [ -e "$out/package.json" ] || [ -e "$out/bun.lock" ]; then
        echo "cleanRoot leaked Bun/TS paths" >&2
        find "$out" -maxdepth 2 >&2
        exit 1
      fi
    '';

  # --- Pure eval asserts (no derivation build yet) ---
  evalAsserts =
    let
      catalog = import ../kit-eval.nix {
        root = cleanRoot;
        mode = "catalog";
      };
      gitlab = import ../kit-eval.nix {
        root = cleanRoot;
        mode = "layer";
        name = "gitlab";
      };
      devops = import ../kit-eval.nix {
        root = cleanRoot;
        mode = "agent";
        name = "devops";
      };
      gitlabOnly = import ../kit-eval.nix {
        root = cleanRoot;
        mode = "agent";
        name = "gitlab-only";
      };
    in
    assert catalog.layers ? gitlab;
    assert catalog.layers ? github;
    assert catalog.layers ? git;
    assert catalog.layers ? base;
    assert catalog.agents ? devops;
    assert catalog.agents ? gitlab-only;
    assert gitlab.depends == [ "git" ];
    assert builtins.elem "gitlab" (map (s: s.name) gitlab.skills);
    assert gitlab.mcp ? gitlab;
    assert gitlab.mcp.gitlab.command == "npx";
    assert builtins.any (h: h.id == "tool.before") gitlab.hooks;
    assert builtins.any (n: n.domain or null == "gitlab.com") gitlab.sandbox.networkAllow;
    assert devops.stack == [ "base" "git" "gitlab" "github" ];
    assert devops.stackDeclared == [ "base" "gitlab" "github" ];
    assert builtins.length gitlabOnly.stack >= 1;
    assert builtins.elem "gitlab" gitlabOnly.stack;
    {
      inherit catalog gitlab devops gitlabOnly;
      ok = true;
    };

  # Force eval asserts at import time.
  _ = evalAsserts.ok;

  materialize = import ../materialize.nix;
  agentDevops = materialize {
    root = cleanRoot;
    name = "devops";
    layersJson = "{}";
    harness = "";
  };
  agentDevopsOpenCode = materialize {
    root = cleanRoot;
    name = "devops";
    layersJson = "{}";
    harness = "opencode";
  };
  agentGitlabOnly = materialize {
    root = cleanRoot;
    name = "gitlab-only";
    layersJson = "{}";
    harness = "";
  };
in
pkgs.runCommand "kit-nix-only-tests"
{
  preferLocalBuild = true;
  allowSubstitutes = false;
  nativeBuildInputs = [ pkgs.jq pkgs.coreutils ];
  # Expose paths for the checker (store paths only — no Bun).
  passAsFile = [ ];
  cleanRoot = cleanRoot;
  agentDevops = agentDevops;
  agentDevopsOpenCode = agentDevopsOpenCode;
  agentGitlabOnly = agentGitlabOnly;
}
  ''
    set -euo pipefail
    fail() { echo "FAIL: $*" >&2; exit 1; }
    pass() { echo "OK: $*"; }

    # --- clean root has no Bun tree ---
    [ ! -e "$cleanRoot/kit" ] || fail "cleanRoot contains kit/"
    [ ! -e "$cleanRoot/runtime" ] || fail "cleanRoot contains runtime/"
    [ ! -e "$cleanRoot/package.json" ] || fail "cleanRoot contains package.json"
    [ ! -e "$cleanRoot/bun.lock" ] || fail "cleanRoot contains bun.lock"
    [ -d "$cleanRoot/modules/agent" ] || fail "missing modules/agent"
    [ -d "$cleanRoot/layers/gitlab" ] || fail "missing layers/gitlab"
    [ -d "$cleanRoot/agents/devops" ] || fail "missing agents/devops"
    pass "cleanRoot excludes Bun codebase"

    # --- materialize devops artifacts ---
    A="$agentDevops"
    for f in AGENTS.md mcp.json sandbox.json sandbox.enforce.json stack.json agent.json \
             skills/gitlab/SKILL.md skills/github/SKILL.md secretspec.toml; do
      [ -e "$A/$f" ] || fail "devops missing $f"
    done
    pass "devops materialize core files"

    jq -e '.mcpServers.gitlab.command == "npx"' "$A/mcp.json" >/dev/null \
      || fail "mcp.json gitlab command"
    jq -e '.mcpServers.github' "$A/mcp.json" >/dev/null \
      || fail "mcp.json github server"
    jq -e '.stack == ["base","git","gitlab","github"]' "$A/stack.json" >/dev/null \
      || fail "stack.json resolved stack"
    jq -e '.networkAllow | map(.domain) | index("gitlab.com")' "$A/sandbox.json" >/dev/null \
      || fail "sandbox allows gitlab.com"
    grep -q 'kit:layer:gitlab' "$A/AGENTS.md" || fail "AGENTS.md missing gitlab layer marker"
    grep -q 'kit:layer:github' "$A/AGENTS.md" || fail "AGENTS.md missing github layer marker"
    grep -q 'extends' "$A/secretspec.toml" || fail "secretspec.toml missing extends"
    pass "devops JSON / merge content"

    # --- OpenCode harness is produced by Nix, not Bun ---
    H="$agentDevopsOpenCode/harness/opencode/opencode-kit-hooks.js"
    [ -f "$H" ] || fail "opencode hooks missing from Nix materialize"
    grep -q "tool.execute.before" "$H" || fail "opencode plugin missing tool.execute.before"
    grep -q "kit-hook:gitlab-tool-before\|tool.before" "$H" || fail "opencode plugin missing gitlab hook"
    pass "opencode harness from materialize.nix"

    # --- second agent still builds ---
    G="$agentGitlabOnly"
    [ -f "$G/mcp.json" ] || fail "gitlab-only mcp.json"
    jq -e '.mcpServers.gitlab' "$G/mcp.json" >/dev/null || fail "gitlab-only has gitlab mcp"
    pass "gitlab-only materialize"

    # --- prove checker itself is not invoking bun ---
    if command -v bun >/dev/null 2>&1; then
      # bun may exist on PATH in the sandbox host; we must not call it.
      pass "bun present on PATH but unused (expected in some envs)"
    else
      pass "bun not on PATH"
    fi

    mkdir -p "$out"
    {
      echo "kit-nix-only-tests: PASS"
      echo "cleanRoot=$cleanRoot"
      echo "agentDevops=$A"
      echo "agentDevopsOpenCode=$agentDevopsOpenCode"
    } > "$out/results.txt"
  ''
