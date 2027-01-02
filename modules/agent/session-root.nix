# session-root.nix — FHS-ish root for bwrap --ro-bind from the given packages.
# Called via lib.sessionRootAgent / lib.sessionRootLayer; do not invoke with
# --argstr root.
#
# Uses buildEnv (not buildFHSEnv) so the derivation is a plain store tree with
# /bin/bash as a store symlink when bash is in `packages`. The closure stays
# in the Nix store and is published with `nix copy` — do not copy store paths
# into $out (that produced a fat NAR and duplicated shared deps).
#
# Layer roots are that layer's `packages` only. Agent roots pass the merged
# compose packages plus session plumbing (bash, coreutils, bwrap, util-linux).
# A package-less layer is not a bwrap root.
#
# A package that must land outside those trees names the extra top-level dirs
# in `passthru.sessionRootLinks` (layers/fhs-loader: `[ "/lib64" ]` for the
# x86_64 FHS loader). Only then is the dir linked, so a root whose packages
# ask for nothing is the same derivation as before.
#
{
  pkgs,
  name,
  packages,
}:
let
  inherit (pkgs) lib;
  extraLinks = lib.unique (lib.concatMap (p: p.sessionRootLinks or [ ]) packages);
  rootEnv = pkgs.buildEnv {
    name = "${name}-env";
    paths = packages;
    pathsToLink = [
      "/bin"
      "/usr"
      "/lib"
      "/etc"
    ]
    ++ extraLinks;
  };
in
pkgs.runCommand name { } ''
  ${
    if packages == [ ] then
      ""
    else
      ''
        cp -a ${rootEnv}/. "$out/"
        chmod -R u+w "$out"
      ''
  }
  # Scripts outside nixpkgs hardcode the FHS interpreter paths:
  # `#!/usr/bin/env bash`, `#!/usr/bin/python3`. NixOS has /usr/bin, but a
  # buildEnv root only links /bin, so those scripts failed inside a session
  # with "/usr/bin/env: bad interpreter: No such file or directory". Mirror
  # every /bin entry under /usr/bin with a relative link.
  if [ -d "$out/bin" ]; then
    mkdir -p "$out/usr/bin"
    for entry in "$out"/bin/*; do
      [ -e "$entry" ] || [ -L "$entry" ] || continue
      target="$out/usr/bin/$(basename "$entry")"
      if [ ! -e "$target" ] && [ ! -L "$target" ]; then
        ln -s "../../bin/$(basename "$entry")" "$target"
      fi
    done
  fi
  mkdir -p \
    "$out/home/agent" \
    "$out/tmp" \
    "$out/run" \
    "$out/dev" \
    "$out/proc" \
    "$out/nix/store" \
    "$out/etc"
  # Placeholders so bwrap can overlay host DNS without replacing /etc
  # (which holds the CA bundle from pkgs.cacert).
  touch "$out/etc/resolv.conf" "$out/etc/hosts"
  # Real files too: the runtime covers them with ones that name the session's
  # own user (`session_ns::user_files`), and a runnable image, whose user is
  # root, uses them as they are.
  rm -f "$out/etc/passwd" "$out/etc/group"
  printf '%s\n' \
    'root:x:0:0:root:/home/agent:/bin/bash' \
    'nobody:x:65534:65534:nobody:/var/empty:/bin/false' > "$out/etc/passwd"
  printf '%s\n' 'root:x:0:' 'nogroup:x:65534:' > "$out/etc/group"
''
