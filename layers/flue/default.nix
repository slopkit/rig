# Flue layer — owns Node 26, `@flue/*`, and the warm session service binary.
#
# Agent Node packages land under `/lib/node_modules`, so anything installed
# under `/lib` (this layer's `@flue/*`, the agency layer's `@slopkit/agency`)
# resolves them through the normal Node walk. Workspace dependencies stay in
# `workdir/node_modules` — the two trees never merge.
{ lib, pkgs, ... }:
let
  nodejs = pkgs.nodejs_26;

  # Explicit fileset: `node_modules/` next to the sources must never reach the
  # store, whether or not the evaluating tree honours `.gitignore`.
  serverSrc = lib.fileset.toSource {
    root = ./server;
    fileset = lib.fileset.unions [
      ./server/package.json
      ./server/package-lock.json
      ./server/src
    ];
  };

  flueNpm = pkgs.buildNpmPackage {
    pname = "flue-agent-server";
    version = "0.1.0";
    src = serverSrc;
    npmDepsHash = "sha256-GaCCU5WQHDl0DPoJzRmPZa+oDRYOEI+VJjtFEGe10XY=";
    inherit nodejs;
    dontNpmBuild = true;
    # Native postinstall steps (protobufjs, @google/genai) are not needed to
    # run the service and cannot reach the network in the build sandbox.
    npmFlags = [ "--ignore-scripts" ];

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/lib/node_modules" "$out/lib/flue-agent-server" "$out/bin"
      cp -a node_modules/. "$out/lib/node_modules/"
      cp -a src/. "$out/lib/flue-agent-server/"
      cat > "$out/bin/flue-agent-server" <<EOF
      #!${pkgs.runtimeShell}
      exec ${nodejs}/bin/node "$out/lib/flue-agent-server/server.mjs" "\$@"
      EOF
      chmod +x "$out/bin/flue-agent-server"
      runHook postInstall
    '';

    meta = {
      description = "Warm Flue session service (start() plus a loopback work endpoint)";
      mainProgram = "flue-agent-server";
    };
  };
in
{
  agent.layers.flue = {
    enable = lib.mkDefault false;
    description = "Node 26 + Flue runtime and the warm `flue-agent-server` session service.";
    depends = [ ];

    skills = [
      {
        name = "flue";
        path = ./SKILL.md;
      }
    ];

    packages = [ nodejs flueNpm ];

    sandbox = {
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}
