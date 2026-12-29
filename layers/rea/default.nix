# REA (Reverse Engineer Anything) layer: one wrapped `rea` CLI that finds
# Ghidra, JDK 25 and procps by store path, the pinned upstream
# reverse-engineer-anything skill, and its stdio MCP server limited to a
# useful subset of tool families. x86_64-linux only.
{ pkgs, ... }:
let
  # The skill pin and the CLI track the same upstream tree. Bump rev and hash
  # together, and only when pkgs.rea moves with them.
  pin = {
    repo = "morluto/rea";
    rev = "fc6867c5145d81031fe7637a56b75e4b720f20c9";
    hash = "sha256-+DA+CxBJEP01art536xBq9KLHjry7EulyO2Y1nPtB1k=";
  };

  # The secret defaults and the MCP command name store paths only as text,
  # which is no Nix reference: a runtime that copies just the root's closure
  # would miss them. This package is linked into the root (bin/rea) and
  # refers to Ghidra, the JDK and procps, so all three ride in the closure.
  # The wrapper's defaults also hold when a harness starts the MCP server
  # without the session env. `--prefix PATH` is how procps reaches REA: on
  # Linux its supervisor probes /bin/ps, /usr/bin/ps and
  # /run/current-system/sw/bin/ps before it looks on PATH, and a rig session
  # has none of those.
  rea =
    pkgs.runCommand "rea-7.0.0-wrapped"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
      }
      ''
        mkdir -p "$out/bin"
        makeWrapper ${pkgs.rea}/bin/rea "$out/bin/rea" \
          --set-default GHIDRA_INSTALL_DIR ${pkgs.ghidra}/lib/ghidra \
          --set-default JAVA_HOME ${pkgs.jdk25.home} \
          --prefix PATH : ${pkgs.procps}/bin
      '';
in
{
  description = "REA (Reverse Engineer Anything): analyze shipped binaries and packaged JS offline with the rea CLI and stdio MCP server, Ghidra 12.2 and JDK 25 as the engine, and the pinned reverse-engineer-anything skill. Supported on x86_64-linux.";

  packages = [ rea ];

  skills = [
    (
      pin
      // {
        name = "reverse-engineer-anything";
        skill = ".agents/skills/reverse-engineer-anything";
      }
    )
  ];

  mcp.rea = {
    description = "REA analysis and decompilation (stdio): open a binary or JS app, decompile functions and collect Evidence with Ghidra.";
    command = "${rea}/bin/rea";
    args = [ "mcp" ];
    env.REA_MCP_TOOL_FAMILIES = "session,direct,enhanced,electron";
  };

  secrets = {
    GHIDRA_INSTALL_DIR = {
      description = "Ghidra 12.2 installation directory the REA Ghidra provider runs";
      required = false;
      default = "${pkgs.ghidra}/lib/ghidra";
    };
    JAVA_HOME = {
      description = "JDK 25 home the REA Ghidra provider launches Ghidra with";
      required = false;
      default = "${pkgs.jdk25.home}";
    };
  };

  # Every workflow this layer enables reads local files; keep egress empty.
  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
