{ stdenv }:
stdenv.mkDerivation {
  pname = "secretGuard-preload";
  version = "0.1.0";
  src = ./.;
  buildPhase = ''
    runHook preBuild
    $CC -shared -fPIC -o libsecretGuard.so secretGuard.c -ldl
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p "$out/lib"
    cp libsecretGuard.so "$out/lib/libsecretGuard.so"
    runHook postInstall
  '';
  meta.description = "LD_PRELOAD: swap secretGuard fakes at exec and OpenSSL write";
}
