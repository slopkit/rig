# Flue layer — owns Node 26, `@flue/*`, and the warm session service binary.
#
# Agent Node packages land under `/lib/node_modules`, so anything installed
# under `/lib` (this layer's `@flue/*`, the agency layer's `@slopkit/agency`)
# resolves them through the normal Node walk. Workspace dependencies stay in
# `workdir/node_modules` — the two trees never merge.
# Layers and agents that stack this one ship their agent modules only: they
# never vendor `@flue/*`, which this layer owns.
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
      # The service sits under `lib/layers/flue/server/src` and the shared hook
      # contract under `lib/modules/harness` so the service's relative import of
      # the shared module (`../../../../modules/harness/hook-meta.mjs`) resolves
      # the same way it does in the repo checkout. `lib/node_modules` stays put,
      # so `@flue/*` still resolves through the Node walk.
      mkdir -p "$out/lib/node_modules" "$out/lib/layers/flue/server/src" \
        "$out/lib/modules/harness" "$out/bin"
      cp -a node_modules/. "$out/lib/node_modules/"
      cp -a src/. "$out/lib/layers/flue/server/src/"
      cp ${../../modules/harness/hook-meta.mjs} "$out/lib/modules/harness/hook-meta.mjs"
      cat > "$out/bin/flue-agent-server" <<EOF
      #!${pkgs.runtimeShell}
      exec ${nodejs}/bin/node "$out/lib/layers/flue/server/src/server.mjs" "\$@"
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
  description = "Node 26 + Flue runtime and the warm `flue-agent-server` session service.";

  # Flue keeps no state under `$HOME`: the submission store lives in the
  # external `FLUE_DB_MODULE` adapter (or none), and the service root is under
  # `/lib`. No `lifecycle.keepPaths` entry.

  skills = [
    {
      name = "flue";
      path = ./SKILL.md;
    }
  ];

  packages = [
    nodejs
    flueNpm
  ];

  # Template listen address. The runtime allocates a free loopback port per
  # session and rewrites services.json before it starts the service.
  # Composing layers/agents overlay FLUE_AGENT_MODULE and optional
  # FLUE_DB_MODULE onto env.
  services.flue = {
    command = [ "flue-agent-server" ];
    env = {
      FLUE_LISTEN = "127.0.0.1:3583";
      CI_PROJECT_DIR = "/home/agent/workdir";
    };
    ready = {
      tcp = "127.0.0.1:3583";
      timeoutMs = 60000;
    };
    work = {
      kind = "http";
      url = "http://127.0.0.1:3583/v1/prompt";
      # New flue-agent-server accepts `idempotencyKey` and re-attaches to an
      # admitted submission, so the runtime can replay an interrupted turn.
      replay = true;
    };
  };

  sandbox = {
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
