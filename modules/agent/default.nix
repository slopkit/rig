# Agent composition module (devenv integration).
#
# Eval/materialize live in the kit engine flake (`./lib.nix`, `./materialize.nix`).
# Do not reimplement those in TypeScript (see root AGENTS.md / flake ADR).
#
# Layer `packages` / `scripts` are unioned here when a layer is enabled.
# Other devenv options (languages.*, env, processes, …) come from each layer
# file's top-level `config = lib.mkIf config.agent.layers.<name>.enable { … }`
# (static imports in devenv.nix — never `imports = config.…`).
{ lib, config, pkgs, ... }:
let
  cfg = config.agent;

  enabledLayers =
    lib.filterAttrs (_: layer: layer.enable) cfg.layers;

  orderedLayerNames =
    if cfg.stack != [ ] then
      builtins.filter (n: enabledLayers ? ${n}) cfg.stack
    else
      lib.attrNames enabledLayers;

  orderedLayers = map (n: enabledLayers.${n} // { name = n; }) orderedLayerNames;

  allSkills = lib.concatMap (layer: map (s: s // { layer = layer.name; }) layer.skills) orderedLayers;

  allMcp =
    lib.foldl'
      (acc: layer:
        acc // lib.mapAttrs
          (_: mcp: mcp // { layer = layer.name; })
          layer.mcp
      )
      { }
      orderedLayers;

  secretspecExtends =
    lib.filter (p: p != null) (map (l: l.secretspec) orderedLayers);

  mcpProcesses = lib.mapAttrs'
    (server: mcp:
      let
        procName = "mcp-${server}";
        scopeArgs =
          if mcp.secretsScope != null
          then [ "run" "--scope" mcp.secretsScope "--reason" "agentfile MCP ${server}" "--" ]
          else [ "run" "--reason" "agentfile MCP ${server}" "--" ];
        envExports = lib.concatStringsSep " " (
          lib.mapAttrsToList (k: v: "${k}=${lib.escapeShellArg v}") mcp.env
        );
        cmd = lib.concatStringsSep " " (
          [ "secretspec" ] ++ scopeArgs ++ [ mcp.command ] ++ mcp.args
        );
      in
      lib.nameValuePair procName {
        exec = if envExports == "" then cmd else "env ${envExports} ${cmd}";
      }
    )
    allMcp;

  skillsManifest = map (s: {
    inherit (s) name layer;
    path = if s.path == null then null else toString s.path;
    repo = s.repo;
    skill = s.skill;
  }) allSkills;

  mcpManifest = lib.mapAttrs
    (_: mcp: {
      inherit (mcp) command args description layer;
      secretsScope = mcp.secretsScope;
      env = mcp.env;
    })
    allMcp;

  agentMeta = {
    name = cfg.name;
    description = cfg.description;
    stack = orderedLayerNames;
    skills = skillsManifest;
    mcp = mcpManifest;
    secretspecExtends = map toString secretspecExtends;
  };

  agentMetaJson = builtins.toJSON agentMeta;

  buildScript = pkgs.writeShellApplication {
    name = "agentfile-build";
    runtimeInputs = [ pkgs.jq pkgs.coreutils ];
    text = ''
      set -euo pipefail
      # Prefer the Nix materialize derivation (canonical). Fallback keeps devenv UX.
      ROOT="''${AGENTFILE_ROOT:-.}"
      OUT="''${AGENT_DIR:-$ROOT/.agent}"
      AGENT_NAME="''${AGENTFILE_AGENT:-${cfg.name}}"
      if [ -d "$ROOT/agents/$AGENT_NAME" ] && [ -f "$ROOT/agents/$AGENT_NAME/flake.nix" ]; then
        rm -rf "$OUT"
        nix build "$ROOT/agents/$AGENT_NAME#default" -o "$OUT"
        echo "Agent '$AGENT_NAME' built → $OUT (via agent flake)"
        exit 0
      fi

      META_JSON=${lib.escapeShellArg agentMetaJson}
      mkdir -p "$OUT/skills" "$OUT/mcp"
      echo "$META_JSON" | jq '.' > "$OUT/agent.json"
      echo "$META_JSON" | jq -c '.skills[]' | while read -r skill; do
        layer=$(echo "$skill" | jq -r '.layer')
        name=$(echo "$skill" | jq -r '.name')
        path=$(echo "$skill" | jq -r '.path')
        dest="$OUT/skills/''${layer}-''${name}"
        mkdir -p "$dest"
        if [ -d "$path" ]; then
          cp -a "$path"/. "$dest"/
        elif [ -f "$path" ]; then
          base=$(basename "$path")
          cp -a "$path" "$dest/$base"
          if [ "$base" != "SKILL.md" ] && [ ! -f "$dest/SKILL.md" ]; then
            ln -sfn "$base" "$dest/SKILL.md"
          fi
        else
          echo "warning: skill path missing: $path" >&2
        fi
      done
      echo "$META_JSON" | jq '{
        mcpServers: (.mcp | to_entries | map({
          key: .key,
          value: {
            command: "secretspec",
            args: (
              (if .value.secretsScope then ["run", "--scope", .value.secretsScope] else ["run"] end)
              + ["--reason", ("agentfile MCP " + .key), "--", .value.command]
              + .value.args
            ),
            env: (.value.env // {})
          }
        }) | from_entries)
      }' > "$OUT/mcp.json"
      echo "stack=${lib.concatStringsSep "," orderedLayerNames}" > "$OUT/stack.txt"
      echo "Agent '${cfg.name}' built → $OUT (legacy shell fallback)"
    '';
  };

  inspectScript = pkgs.writeShellApplication {
    name = "agentfile-inspect";
    runtimeInputs = [ pkgs.jq ];
    text = ''
      set -euo pipefail
      echo ${lib.escapeShellArg agentMetaJson} | jq .
    '';
  };
in
{
  # Only static imports — never branch imports on `config` (infinite recursion).
  imports = [
    (import ./options.nix { inherit lib; })
  ];

  config = {
    env = {
      AGENTFILE_AGENT = cfg.name;
      AGENTFILE_STACK = lib.concatStringsSep "," orderedLayerNames;
      AGENT_DIR = cfg.dir;
      AGENT_SKILLS_PATH = "${cfg.dir}/skills";
      AGENT_MCP_CONFIG = "${cfg.dir}/mcp.json";
    };

    # Layer packages (first-class) + kit helper scripts.
    packages = lib.mkMerge (
      [
        [
          buildScript
          inspectScript
          pkgs.jq
        ]
      ]
      ++ map (layer: layer.packages) orderedLayers
    );

    scripts = lib.mkMerge (
      [
        {
          agentfile-build.exec = "agentfile-build";
          agentfile-inspect.exec = "agentfile-inspect";
        }
      ]
      ++ map
        (layer: lib.mapAttrs (_: s: { inherit (s) exec; }) layer.scripts)
        orderedLayers
    );

    processes = mcpProcesses;

    # Only show the agent banner when a profile/agent composition is active.
    # Root `devenv shell` is project DX (no layers) — keep it quiet.
    enterShell = lib.mkIf (orderedLayerNames != [ ]) ''
      echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
      echo " agent: ${cfg.name}"
      echo " stack: ${lib.concatStringsSep " → " orderedLayerNames}"
      echo " skills: ${toString (builtins.length allSkills)}  mcp: ${toString (builtins.length (lib.attrNames allMcp))}"
      echo " tip: agentfile-build | agentfile-inspect | devenv up"
      echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    '';
  };
}
