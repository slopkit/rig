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
in
pkgs.buildEnv {
  name = "kit-agent-${agent.name}-root";
  paths = allPackages ++ [ pkgs.bashInteractive pkgs.coreutils pkgs.bubblewrap ];
  pathsToLink = [ "/bin" "/usr" "/lib" "/etc" ];
}
