# Chromium only — slim GStreamer closure + trimmed unwrapped payload.
{ lib, pkgs, ... }:
let
  slimPkgs = pkgs.extend (import ./slim-gst-overlay.nix);
  base = slimPkgs.chromium;

  # Copy unwrapped browser and drop unused locales / Vulkan validation (~75 MiB).
  # Avoids rebuilding Chromium from source.
  slimBrowser = pkgs.runCommand "${base.browser.name}-slim" {
    inherit (base.browser) version meta;
    passthru = base.browser.passthru or { };
  } ''
    cp -a ${base.browser}/. "$out/"
    chmod -R u+w "$out"
    rm -f "$out/libexec/chromium/libVkLayer_khronos_validation.so"
    find "$out/libexec/chromium/locales" -type f ! -name 'en-US*' -delete
  '';

  chromium = pkgs.runCommand "chromium-${base.version}" {
    inherit (base) meta version;
    outputs = [
      "out"
      "sandbox"
    ];
    # Do not pull the fat wrapper (desktop share → full unwrapped) into the layer closure.
    disallowedReferences = [
      base
      base.browser
    ];
  } ''
    mkdir -p "$out/bin"
    ln -sv "${base.sandbox}" "$sandbox"
    cp -a ${base}/bin/chromium "$out/bin/chromium"
    chmod u+w "$out/bin/chromium"
    substituteInPlace "$out/bin/chromium" \
      --replace-fail "${base.browser}" "${slimBrowser}"
    ln -s "$out/bin/chromium" "$out/bin/chromium-browser"
  '';
in
{
  agent.layers.chromium = {
    enable = lib.mkDefault false;
    description = "Chromium with slim GStreamer deps; en-US locales only, no Vulkan validation layer.";
    image = "repo.slopkit.dev/chromium:latest";
    depends = [ ];

    packages = [
      chromium
    ];
  };
}
