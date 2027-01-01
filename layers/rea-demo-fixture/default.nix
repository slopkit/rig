# Demo fixture for the rea layer: a small ELF built from C at Nix build time
# and linked into the session home as `fixtures/config-decoder`. Only
# agents/rea-demo composes it; the C source stays in this layer's flake source
# and never reaches the session.
{ pkgs, ... }:
let
  fixture = pkgs.stdenv.mkDerivation {
    pname = "rea-demo-config-decoder";
    version = "0.1.0";
    src = ./config-decoder.c;
    dontUnpack = true;
    dontStrip = true;
    buildPhase = ''
      runHook preBuild
      $CC -O1 -o config-decoder $src
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      install -Dm755 config-decoder "$out/bin/config-decoder"
      runHook postInstall
    '';
  };
in
{
  description = "REA demo fixture layer: config-decoder, a small ELF built from C at Nix build time and linked into the session home as fixtures/config-decoder.";

  # Demo-only fixture; `rig publish` can still publish it by name.
  publish = false;

  packages = [ fixture ];

  materializeGenerator = _: {
    links."fixtures/config-decoder" = "${fixture}/bin/config-decoder";
  };
}
