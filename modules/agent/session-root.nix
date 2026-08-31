# session-root.nix — FHS-ish root for bwrap --ro-bind from layer packages.
# Called via lib.sessionRootAgent (flake); do not invoke with --argstr root.
#
# Uses buildEnv (not buildFHSEnv) so the derivation is a plain store tree with
# /bin/bash suitable for --ro-bind root / in session bwrap.
#
{ pkgs
, lib
, agent # from evalKit mode=agent
}:
let
  stackLayers = map (n: agent.layers.${n}) agent.stack;
  allPackages = lib.unique (lib.concatMap (l: l.packages) stackLayers);
  rootEnv = pkgs.buildEnv {
    name = "kit-agent-${agent.name}-root-env";
    paths = allPackages ++ [
      pkgs.bashInteractive
      pkgs.coreutils
      pkgs.bubblewrap
      pkgs.util-linux
    ];
    pathsToLink = [ "/bin" "/usr" "/lib" "/etc" ];
  };
in
pkgs.runCommand "kit-agent-${agent.name}-root" { } ''
  mkdir -p "$out"
  cp -a ${rootEnv}/. "$out/"
  chmod u+w "$out"
  mkdir -p \
    "$out/home/agent" \
    "$out/tmp" \
    "$out/dev" \
    "$out/proc" \
    "$out/nix/store"
  ''
