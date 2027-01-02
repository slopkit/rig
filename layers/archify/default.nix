# Archify layer: the pinned archify and archify-pr skills, a wrapper package
# that runs the CLI, the PR wrapper and the stdio MCP server on nodejs_26, a
# Chromium-only Playwright browsers store for the headless browser check, four
# non-required settings defaults, the MCP entry and one AGENTS.md line.
{ layers, pkgs, ... }:
let
  # One pinned tree serves both skills, the wrappers and the MCP server. Bump
  # rev and hash together.
  pin = {
    repo = "tt-a1i/archify";
    rev = "4e9bcf344738873b4ae4601aee8be5a47262ddfa";
    hash = "sha256-C0Yb7zYgXixvi1eLycMShmhcDoJ24T1AAUq9HgfBS70=";
  };
  src = pkgs.fetchFromGitHub {
    owner = "tt-a1i";
    repo = "archify";
    inherit (pin) rev hash;
  };

  # The browser check launches Chrome only; the store carries nothing else.
  browsers = pkgs.playwright-driver.browsers.override {
    withFirefox = false;
    withWebkit = false;
    withFfmpeg = false;
    withChromiumHeadlessShell = false;
  };
  chromiumRevision = pkgs.playwright-driver.browsersJSON.chromium.revision;
  chromiumDirectory =
    "chrome-linux" + (if pkgs.stdenv.hostPlatform.isAarch64 then "-arm64" else "64");
  chrome = "${browsers}/chromium-${chromiumRevision}/${chromiumDirectory}/chrome";

  # The secret defaults and the MCP command name store paths only as text,
  # which is no Nix reference: a runtime that copies just the root's closure
  # would miss the pinned tree and the browsers store. This package is linked
  # into the root (bin/archify, bin/archify-pr, bin/archify-mcp) and refers to
  # both: the wrappers name the tree and Chrome, and share/archify links the
  # tree. The wrapper's defaults also hold when a harness starts the MCP
  # server without the session env.
  archify =
    pkgs.runCommand "archify"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
      }
      ''
        mkdir -p "$out/bin" "$out/share"
        wrap() {
          makeWrapper "${pkgs.nodejs_26}/bin/node" "$out/bin/$1" \
            --add-flags "$2" \
            --set-default ARCHIFY_BIN "${src}/archify/bin/archify.mjs" \
            --set-default ARCHIFY_CHROME "${chrome}" \
            --set-default ARCHIFY_CHROME_NO_SANDBOX 1 \
            --set-default ARCHIFY_UPDATE_CHECK_DISABLED 1
        }
        wrap archify "${src}/archify/bin/archify.mjs"
        wrap archify-pr "${src}/archify-pr/bin/archify-pr.mjs"
        wrap archify-mcp "${src}/archify/mcp/server.mjs"
        ln -s ${src} "$out/share/archify"
      '';
in
{
  description = "Archify: explain a branch or merge request from its code with offline diagram packs and checked diagrams. Pinned upstream skills, their CLI and stdio MCP server, and a Chromium for the browser check.";

  compose = [
    layers.git
    layers.node
  ];

  packages = [
    archify
    pkgs.procps
  ];

  skills = [
    (
      pin
      // {
        name = "archify";
        skill = "archify";
      }
    )
    (
      pin
      // {
        name = "archify-pr";
        skill = "archify-pr";
      }
    )
  ];

  mcp.archify = {
    description = "archify diagram validation, rendering, finalize and code analysis (stdio).";
    command = "${archify}/bin/archify-mcp";
    args = [ ];
    env = { };
  };

  secrets = {
    ARCHIFY_BIN = {
      description = "Pinned archify CLI that archify-pr forwards its commands to";
      required = false;
      default = "${src}/archify/bin/archify.mjs";
    };
    ARCHIFY_CHROME = {
      description = "Chromium executable the headless browser check launches";
      required = false;
      default = chrome;
    };
    ARCHIFY_CHROME_NO_SANDBOX = {
      description = "Run Chrome without its own sandbox: the session sandbox has no user namespaces";
      required = false;
      default = "1";
    };
    ARCHIFY_UPDATE_CHECK_DISABLED = {
      description = "No release-feed check or update notice: a pinned skill is updated by moving the pin";
      required = false;
      default = "1";
    };
  };

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
