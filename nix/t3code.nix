# T3 Code's `t3` CLI and server, from the upstream release archive.
#
# nixpkgs' `t3code` (0.1.8 at the pinned nixpkgs) is behind the release
# line the box seeds (0.1.10 and later) and the pinned nightly. Upstream ships a Linux
# archive per architecture: a Node single-executable `t3`, the web client,
# and node_modules with prebuilt native addons. autoPatchelf points them at
# the store's glibc and libstdc++; the musl builds of two addons are dropped
# because glibc hosts never load them.
#
# The executable is not stripped: the SEA blob lives inside it.
#
# Bump: change `version`, then take both hashes from the release's SHA256SUMS
# (`nix hash to-sri --type sha256 <hex>`). The box seeds T3 settings only for
# the release lines in TESTED_MIN..TESTED_MAX of nix/rig-box/seed-t3.py (and
# rig-cli/src/rigbox/t3_settings.rs); widen both once the VM test passes.
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  makeWrapper,
  vulkan-loader,
  git,
}:
let
  # The nightly the box design pins (same as `rig box setup`).
  version = "0.1.17-nightly.20261219.6451";
  archives = {
    x86_64-linux = {
      key = "linux-x64";
      hash = "sha256-byZJHLxs4dO3hXjEzBNfS5JSXcantfGqEpCF2WVkFjA=";
    };
    aarch64-linux = {
      key = "linux-arm64";
      hash = "sha256-l8aw0AfCGD0/7pC4zz2ivgbSCfsuqp0FzOrvyJPgtaA=";
    };
  };
  archive =
    archives.${stdenv.hostPlatform.system}
      or (throw "t3code: no release archive for ${stdenv.hostPlatform.system}");
in
stdenv.mkDerivation {
  pname = "t3code";
  inherit version;

  src = fetchurl {
    url = "https://github.com/pingdotgg/t3code/releases/download/v${version}/t3-${version}-${archive.key}.tar.gz";
    inherit (archive) hash;
  };

  nativeBuildInputs = [
    autoPatchelfHook
    makeWrapper
  ];
  buildInputs = [
    stdenv.cc.cc.lib
    vulkan-loader
  ];

  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;

  installPhase = ''
    runHook preInstall
    find node_modules -type d \( -name '*musl*' \) -prune -exec rm -rf {} +
    mkdir -p $out/libexec/t3code $out/bin
    cp -r . $out/libexec/t3code/
    # T3 shells out to git for projects and worktrees.
    makeWrapper $out/libexec/t3code/t3 $out/bin/t3 \
      --suffix PATH : ${lib.makeBinPath [ git ]}
    runHook postInstall
  '';

  passthru = {
    inherit version;
  };

  meta = {
    description = "T3 Code CLI and server (upstream release build)";
    homepage = "https://github.com/pingdotgg/t3code";
    license = lib.licenses.mit;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    platforms = builtins.attrNames archives;
    mainProgram = "t3";
  };
}
