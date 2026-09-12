{ stdenv }:
stdenv.mkDerivation {
  pname = "secret-guard-preload";
  version = "0.1.0";
  src = ./.;
  buildPhase = ''
    runHook preBuild
    $CC -shared -fPIC -o libsecretguard.so secret-guard.c -ldl
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p "$out/lib"
    cp libsecretguard.so "$out/lib/libsecretguard.so"
    runHook postInstall
  '';
  meta.description = "LD_PRELOAD: swap secret-guard fakes at exec and OpenSSL write";
}
