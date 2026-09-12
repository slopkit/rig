# agent-browser CLI + skills dumped from the installed binary at layer build.
# Do not ship the skills.sh stub; each build runs `agent-browser skills get`.
# Chromium lives in the `chromium` layer (depends).
{ lib, pkgs, ... }:
let
  skillData = "${pkgs.agent-browser}/skill-data";
  skillNames = lib.attrNames (
    lib.filterAttrs (_: t: t == "directory") (builtins.readDir skillData)
  );
  allowedDomains = [ "slopkit.dev" "*.slopkit.dev" ];

  extractedSkills = pkgs.runCommand "agent-browser-layer-skills"
    {
      nativeBuildInputs = [ pkgs.agent-browser pkgs.jq ];
    }
    ''
      set -euo pipefail
      mkdir -p "$out"
      listed="$(agent-browser skills list --json | jq -r '.data[].name')"
      [ -n "$listed" ]
      for name in $listed; do
        mkdir -p "$out/$name"
        src="$(agent-browser skills path "$name")"
        if [ -d "$src" ]; then
          cp -a "$src"/. "$out/$name/"
          chmod -R u+w "$out/$name"
        fi
        agent-browser skills get "$name" --full > "$out/$name/SKILL.md"
      done
      [ -f "$out/core/SKILL.md" ]
      if [ -f "$out/agent-browser/SKILL.md" ] && grep -q 'discovery stub' "$out/agent-browser/SKILL.md"; then
        echo "refusing skills.sh stub at $out/agent-browser/SKILL.md" >&2
        exit 1
      fi
    '';
in
{
  agent.layers.agent-browser = {
    enable = lib.mkDefault false;
    description = "agent-browser CLI plus skills extracted from `agent-browser skills get --full`.";
    image = "repo.slopkit.dev/agent-browser:latest";
    depends = [ "chromium" ];
    secrets = {
      AGENT_BROWSER_ALLOWED_DOMAINS = {
        description = "Comma-separated domain patterns for agent-browser navigation";
        required = false;
        default = "slopkit.dev,*.slopkit.dev";
      };
    };

    packages = [
      pkgs.agent-browser
    ];

    skills = map
      (name: {
        inherit name;
        path = "${extractedSkills}/${name}";
      })
      skillNames;

    sandbox = {
      network.allow = map (domain: { inherit domain; }) allowedDomains;
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}
