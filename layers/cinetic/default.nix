# cinetic layer — the two cinetic skills, the Remotion kit's node_modules,
# ffmpeg/ffprobe, a Python with numpy and OpenCV, and a headless Chrome shell.
{ layers, pkgs, ... }:
let
  rev = "3f7836b6b7b49f09c4b9768d8930b1ca8004164b";
  hash = "sha256-8YRezmRnMIRmhhqzokg+MoQcQE1h/MLXStcUOBydXhI=";

  src = pkgs.fetchFromGitHub {
    owner = "Leonxlnx";
    repo = "cinetic";
    inherit rev hash;
  };

  # Build the kit's node_modules once, offline. Rig sessions are a buildEnv
  # tree with no dynamic loader, so a prebuilt compositor or esbuild binary
  # fetched at run time cannot start; autoPatchelf points them at the store's
  # glibc and libstdc++.
  kit = pkgs.buildNpmPackage {
    pname = "cinetic-kit";
    version = "2.0.0";
    src = "${src}/skills/cinetic/kit";
    npmDepsHash = "sha256-0yyzf/XW5FvxP2bQHEdp3RsQ0hJk42xW12+mJEwU2fs=";
    nodejs = pkgs.nodejs_26;
    dontNpmBuild = true;
    dontNpmInstall = true;

    nativeBuildInputs = [ pkgs.autoPatchelfHook ];
    buildInputs = [
      pkgs.stdenv.cc.cc.lib
      pkgs.zlib
    ];

    installPhase = ''
      runHook preInstall
      mkdir -p "$out"
      cp -a node_modules "$out/node_modules"
      # A glibc host never loads the musl compositor; drop it so autoPatchelf
      # does not look for a musl loader.
      find "$out/node_modules/@remotion" -maxdepth 1 -type d -name '*-musl' -exec rm -rf {} +
      runHook postInstall
    '';

    meta = {
      description = "The cinetic Remotion kit's node_modules";
    };
  };

  # The Chrome headless shell Remotion renders with and the kit's
  # node_modules. The session root links only /bin, /usr, /lib and /etc, so
  # expose the shell under /bin and put a share symlink to the kit in the same
  # package: the root references this package through /bin, and this package
  # references both store paths, so the root's closure carries the shell and
  # the kit to runners that copy only the closure.
  browsers = pkgs.playwright-driver.browsers.override {
    withChromium = false;
    withFirefox = false;
    withWebkit = false;
    withFfmpeg = false;
  };
  headlessShell = "${browsers}/chromium_headless_shell-1255/chrome-headless-shell-linux64/chrome-headless-shell";
  browser = pkgs.runCommand "cinetic-browser" { } ''
    mkdir -p "$out/bin" "$out/share"
    ln -s ${headlessShell} "$out/bin/chrome-headless-shell"
    ln -s ${kit} "$out/share/cinetic-kit"
  '';

  python = pkgs.python3.withPackages (
    ps: with ps; [
      numpy
      opencv4
    ]
  );

  # Media hosts the skill fetches sounds, music, footage and marks from.
  mediaHosts = [
    "assets.mixkit.co"
    "mixkit.co"
    "cdn.coverr.co"
    "coverr.co"
    "isorepublic.com"
    "burst.shopifycdn.com"
    "opengameart.org"
    "kenney.nl"
    "incompetech.com"
    "api.svgl.app"
    "svgl.app"
    "cdn.jsdelivr.net"
  ];
in
{
  description = "cinetic: the Remotion film kit, cinetic and cinetic-studio skills, ffmpeg/ffprobe, Python with numpy and OpenCV, and a headless Chrome shell.";

  compose = [ layers.node ];

  packages = [
    kit
    browser
    pkgs.ffmpeg
    python
  ];

  skills = [
    {
      name = "cinetic";
      repo = "Leonxlnx/cinetic";
      skill = "cinetic";
      inherit rev hash;
    }
    {
      name = "cinetic-studio";
      repo = "Leonxlnx/cinetic";
      skill = "cinetic-studio";
      inherit rev hash;
    }
  ];

  secrets = {
    CINETIC_BROWSER = {
      description = "Chrome headless shell Remotion renders with (--browser-executable)";
      required = false;
      default = headlessShell;
    };
    CINETIC_NODE_MODULES = {
      description = "The cinetic kit's prebuilt node_modules: link or copy it as the film project's node_modules";
      required = false;
      default = "${kit}/node_modules";
    };
  };

  sandbox = {
    network.allow = map (domain: { inherit domain; }) mediaHosts;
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
