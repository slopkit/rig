# @opencode-ai/plugin for OpenCode layer tools. Materialize copies this
# into `.config/opencode/node_modules` so a fresh session home does not
# npm-install on first boot.
{ lib, pkgs }:
let
  src = lib.fileset.toSource {
    root = ./plugin;
    fileset = lib.fileset.unions [
      ./plugin/package.json
      ./plugin/package-lock.json
    ];
  };
  version = (builtins.fromJSON (builtins.readFile ./plugin/package.json)).dependencies."@opencode-ai/plugin";
in
pkgs.buildNpmPackage {
  pname = "opencode-ai-plugin";
  inherit version;
  inherit src;
  npmDepsHash = "sha256-irPJlvbG3L5/t1uvg7Xr6LHM5n4PxaABK6a2G+2cOkQ=";
  dontNpmBuild = true;
  npmFlags = [ "--ignore-scripts" ];

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/lib"
    cp -a node_modules "$out/lib/node_modules"
    runHook postInstall
  '';

  meta = {
    description = "Pinned @opencode-ai/plugin for OpenCode layer tools";
  };
}
