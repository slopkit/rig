# Layer: pile — what an agent needs to work in a Pile Thread. Pile is a server
# for git, prompts and changes; every line in it leads back to the tool call
# that wrote it.
#
# Pile creates the session with PILE_URL, PILE_ORG, PILE_THREAD, PILE_MCP and
# PILE_TOKEN_FILE, and uploads a new token to that file for every Turn. So
# everything here reads the file again for each request:
#
# - git asks `pile-session credential` for the password,
# - the harness starts `pile-session mcp`, which passes MCP on to PILE_MCP,
# - the service `pile` looks at the checkouts around every tool call and sends
#   what changed. The runtime tells it about turns (`turns` in a service).
#
# Without the variables all three do nothing, so an image with this layer also
# runs outside Pile.
{
  layers,
  lib,
  pkgs,
  ...
}:
let
  session = (pkgs.callPackage ../../nix/rust-platform.nix { }).buildRustPackage {
    pname = "pile-session";
    version = "0.0.0";
    src = lib.fileset.toSource {
      root = ./session;
      fileset = lib.fileset.unions [
        ./session/Cargo.lock
        ./session/Cargo.toml
        ./session/src
      ];
    };
    cargoLock.lockFile = ./session/Cargo.lock;
    # The tests make repositories.
    nativeCheckInputs = [ pkgs.gitMinimal ];
    meta = {
      description = "What an agent's session does for Pile";
      mainProgram = "pile-session";
      license = lib.licenses.eupl12;
    };
  };
in
{
  description = "Work in a Pile Thread: git and the Thread's tools with the Turn's own token, and a snapshot of the checkout around every tool call.";
  compose = [ layers.git ];

  packages = [ session ];

  # The other global file, ~/.gitconfig, stays free for the user's own.
  files.".config/git/config".source = ./gitconfig;

  # Declared so that the runtime gives the session's values to the server: a
  # harness need not pass its own environment on.
  mcp.pile = {
    description = "The tools of the Pile Thread this session works in.";
    command = "pile-session";
    args = [ "mcp" ];
    env = {
      PILE_URL = "";
      PILE_ORG = "";
      PILE_THREAD = "";
      PILE_MCP = "";
      PILE_TOKEN_FILE = "";
    };
  };

  services.pile = {
    command = [
      "pile-session"
      "turns"
    ];
    turns = { };
  };
}
