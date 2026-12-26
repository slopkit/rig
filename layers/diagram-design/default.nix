# Diagram-design layer: the upstream diagram-design skill, a Python that can
# import Playwright, a Chromium-only Playwright browsers store, the skill's
# stdio MCP server, and its export and import commands for Claude Code and
# OpenCode.
{ pkgs, ... }:
let
  # One pinned tree serves the skill, the MCP server and the commands. Bump
  # rev and hash together.
  pin = {
    repo = "cathrynlavery/diagram-design";
    rev = "aadb0331b392a43329d6bae45f5976e22a519a24";
    hash = "sha256-rWbYda9aQUssgVOplubY/MIyKg6yhypVV5dS2iOspgA=";
  };
  src = pkgs.fetchFromGitHub {
    owner = "cathrynlavery";
    repo = "diagram-design";
    inherit (pin) rev hash;
  };

  # nixpkgs builds python3Packages.playwright on playwright-driver, so the
  # browser revisions below are the ones its driver launches.
  browsers = pkgs.playwright-driver.browsers.override {
    withFirefox = false;
    withWebkit = false;
    withFfmpeg = false;
  };

  # The secret defaults and the MCP args name store paths only as text, which
  # is no Nix reference: a runtime that copies just the root's closure would
  # miss both. This package is linked into the root (bin/python3) and refers
  # to the browsers (its wrapper) and the pinned tree (share/), so both ride
  # in the closure. The wrapper's defaults also hold when a harness starts
  # the MCP server without the session env.
  python =
    pkgs.runCommand "diagram-design-python"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
        pyenv = pkgs.python3.withPackages (ps: [ ps.playwright ]);
      }
      ''
        mkdir -p "$out/bin" "$out/share"
        for name in python3 python; do
          makeWrapper "$pyenv/bin/$name" "$out/bin/$name" \
            --set-default PLAYWRIGHT_BROWSERS_PATH ${browsers} \
            --set-default PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS true
        done
        ln -s ${src} "$out/share/diagram-design"
      '';

  commands = [
    "export-diagram"
    "import-mermaid"
    "import-drawio"
    "import-excalidraw"
    "import-plantuml"
  ];
in
{
  description = "Diagram-design: draw architecture, sequence and flow diagrams as one HTML + SVG file, check their geometry and export PNG, SVG or PDF. Pinned upstream skill, its MCP server, Playwright and a Chromium browser.";

  packages = [ python ];

  skills = [
    (
      pin
      // {
        name = "diagram-design";
        skill = "diagram-design";
      }
    )
  ];

  mcp."diagram-design" = {
    description = "diagram-design checks and exports (stdio): check, render, export.";
    command = "${python}/bin/python3";
    args = [ "${src}/skills/diagram-design/scripts/mcp_server.py" ];
    env = { };
  };

  secrets = {
    PLAYWRIGHT_BROWSERS_PATH = {
      description = "Playwright browsers store (Chromium only) the exporter launches";
      required = false;
      default = "${browsers}";
    };
    PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = {
      description = "Skip Playwright's host library check: the Nix browsers carry their own";
      required = false;
      default = "true";
    };
  };

  # The example diagrams link Google Fonts; without them text widths, and so
  # the measured geometry, change.
  sandbox.network.allow = [
    { domain = "fonts.googleapis.com"; }
    { domain = "fonts.gstatic.com"; }
  ];

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };

  # Claude Code reads `.claude/commands`, OpenCode 2.5.1 `.opencode/command`.
  # Store links rather than `files`, which read their source during
  # evaluation and would make the fetch an import-from-derivation.
  materializeGenerator = _: {
    links = builtins.listToAttrs (
      builtins.concatMap (name: [
        {
          name = ".claude/commands/${name}.md";
          value = "${src}/commands/${name}.md";
        }
        {
          name = ".opencode/command/${name}.md";
          value = "${src}/commands/${name}.md";
        }
      ]) commands
    );
  };
}
