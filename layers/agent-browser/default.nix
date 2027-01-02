# agent-browser CLI + skills dumped from the installed binary at layer build.
# Do not ship the skills.sh stub; each build runs `agent-browser skills get`.
# Chromium lives in the `chromium` layer (depends).
{
  lib,
  layers,
  pkgs,
  ...
}:
let
  skillData = "${pkgs.agent-browser}/skill-data";
  skillNames = lib.attrNames (lib.filterAttrs (_: t: t == "directory") (builtins.readDir skillData));
  allowedDomains = [
    "slopkit.dev"
    "*.slopkit.dev"
  ];
  # Where a page may come from. A session's own servers count too: that is
  # where an agent tries what it just built, and its shell reaches them anyway.
  browsedDomains = allowedDomains ++ [
    "localhost"
    "127.0.0.1"
  ];

  # libfontconfig reads /etc/fonts/fonts.conf, and a session root has none
  # unless a layer ships it: Chromium then starts with no fonts and hung
  # rendering pages that load web fonts (the agency tester on rig!151). The
  # session root links every package's /etc, so this file lands there. Without
  # fontconfig's own rules no family has a fallback, and every page that names
  # `system-ui`, `sans-serif` or `monospace` was drawn in the first font found,
  # DejaVu Math TeX Gyre, which has serifs.
  fontsConf = pkgs.runCommand "agent-browser-fonts-conf" { } ''
    mkdir -p "$out/etc/fonts"
    cp ${
      pkgs.makeFontsConf {
        fontDirectories = [ pkgs.dejavu_fonts ];
        includes = [ "${pkgs.fontconfig.out}/etc/fonts/conf.d" ];
      }
    } "$out/etc/fonts/fonts.conf"
  '';

  extractedSkills =
    pkgs.runCommand "agent-browser-layer-skills"
      {
        nativeBuildInputs = [
          pkgs.agent-browser
          pkgs.jq
        ];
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
  description = "agent-browser CLI plus skills extracted from `agent-browser skills get --full`.";
  image = "repo.slopkit.dev/agent-browser:latest";
  compose = [ layers.chromium ];
  secrets = {
    AGENT_BROWSER_ALLOWED_DOMAINS = {
      description = "Comma-separated domain patterns for agent-browser navigation";
      required = false;
      default = lib.concatStringsSep "," browsedDomains;
    };
  };

  packages = [
    pkgs.agent-browser
    fontsConf
  ];

  skills = map (name: {
    inherit name;
    path = "${extractedSkills}/${name}";
  }) skillNames;

  sandbox = {
    network.allow = map (domain: { inherit domain; }) allowedDomains;
    fs.writeAllow = [
      "/workspace"
      "/home/agent"
    ];
  };

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
