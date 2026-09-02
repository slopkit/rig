# session-root.nix — FHS-ish root for bwrap --ro-bind from layer packages.
# Called via lib.sessionRootAgent / lib.sessionRootLayer; do not invoke with
# --argstr root.
#
# Uses buildEnv (not buildFHSEnv) so the derivation is a plain store tree with
# /bin/bash as a store symlink. The closure stays in the Nix store and is
# published with `nix copy` into the repo binary cache — do not copy store
# paths into $out (that produced a fat NAR and duplicated shared deps).
#
{ pkgs
, name
, packages
}:
let
  rootEnv = pkgs.buildEnv {
    name = "${name}-env";
    paths = packages ++ [
      pkgs.bashInteractive
      pkgs.coreutils
      pkgs.bubblewrap
      pkgs.util-linux
    ];
    pathsToLink = [ "/bin" "/usr" "/lib" "/etc" ];
  };
in
pkgs.runCommand name { } ''
  cp -a ${rootEnv}/. "$out/"
  chmod -R u+w "$out"
  mkdir -p \
    "$out/home/agent" \
    "$out/tmp" \
    "$out/dev" \
    "$out/proc" \
    "$out/nix/store" \
    "$out/etc"
  # Placeholders so bwrap can overlay host DNS without replacing /etc
  # (which holds the CA bundle from pkgs.cacert).
  touch "$out/etc/resolv.conf" "$out/etc/hosts"
''
