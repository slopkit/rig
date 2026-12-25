# FHS loader layer — run prebuilt glibc binaries (release archives, vendored
# node addons) in a session root that has no /lib64.
#
# Such a binary asks the kernel for `/lib64/ld-linux-x86-64.so.2`
# (`/lib/ld-linux-aarch64.so.1` on aarch64). This layer puts nix-ld there; it
# loads the binary with the store's glibc and finds libraries on
# NIX_LD_LIBRARY_PATH. The runtime does not pass layer env to exec and shell
# processes, so nix-ld's own defaults are set to the same glibc and library
# path at build time: a binary runs even from a process whose env was cleared.
# `/etc/profile.d/nix-ld.sh` also exports NIX_LD and NIX_LD_LIBRARY_PATH for
# login shells (`bash -l`), for tools that look for them.
{ lib, pkgs, ... }:
let
  inherit (pkgs) stdenv;
  # glibc's loader, e.g. /nix/store/…-glibc-2.44/lib/ld-linux-x86-64.so.2.
  nixLd = stdenv.cc.bintools.dynamicLinker;
  # libstdc++, libgcc_s and libatomic come from gcc's lib output; libc, libm,
  # libdl, libpthread, librt and libutil from glibc.
  libraryPath = lib.makeLibraryPath [
    stdenv.cc.cc.lib
    pkgs.glibc
  ];
  nix-ld = pkgs.nix-ld.overrideAttrs (old: {
    postPatch = (old.postPatch or "") + ''
      substituteInPlace src/main.rs \
        --replace-fail '"/run/current-system/sw/share/nix-ld/lib/ld.so"' '"${nixLd}"' \
        --replace-fail 'b"/run/current-system/sw/share/nix-ld/lib"' 'b"${libraryPath}"'
    '';
    # The upstream tests assert the NixOS default paths patched out above.
    doCheck = false;
  });
  # /lib64 on x86_64, /lib on aarch64 (nix-ld's own `nix-support/ldpath`).
  libDir = stdenv.hostPlatform.libDir;
  loaderPath = "/${libDir}/${baseNameOf nixLd}";
  loader =
    pkgs.runCommand "fhs-loader"
      {
        passthru = {
          inherit
            nix-ld
            nixLd
            libraryPath
            loaderPath
            ;
          # session-root.nix links only /bin, /usr, /lib and /etc by default.
          sessionRootLinks = lib.optional (libDir != "lib") "/${libDir}";
        };
      }
      ''
        mkdir -p "$out/${libDir}" "$out/etc/profile.d"
        ln -s ${nix-ld}/libexec/nix-ld "$out${loaderPath}"
        cat > "$out/etc/profile.d/nix-ld.sh" <<'SH'
        export NIX_LD=${nixLd}
        export NIX_LD_LIBRARY_PATH=${libraryPath}
        SH
        # bash reads /etc/profile for a login shell; the root has none.
        cat > "$out/etc/profile" <<'SH'
        for f in /etc/profile.d/*.sh; do
          [ -r "$f" ] && . "$f"
        done
        unset f
        SH
      '';
in
{
  description = "FHS dynamic loader (nix-ld) for prebuilt glibc binaries, with NIX_LD and NIX_LD_LIBRARY_PATH for libstdc++, libgcc_s, libatomic and glibc.";

  packages = [ loader ];
}
