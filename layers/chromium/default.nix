# Chromium only — slim GStreamer closure + trimmed unwrapped payload.
{ pkgs, ... }:
let
  slimPkgs = pkgs.extend (import ./slim-gst-overlay.nix);
  base = slimPkgs.chromium;

  # Copy unwrapped browser and drop unused locales / Vulkan validation (~75 MiB).
  # Avoids rebuilding Chromium from source.
  slimBrowser =
    pkgs.runCommand "${base.browser.name}-slim"
      {
        inherit (base.browser) version meta;
        passthru = base.browser.passthru or { };
      }
      ''
        cp -a ${base.browser}/. "$out/"
        chmod -R u+w "$out"
        rm -f "$out/libexec/chromium/libVkLayer_khronos_validation.so"
        find "$out/libexec/chromium/locales" -type f ! -name 'en-US*' -delete
      '';

  chromium =
    pkgs.runCommand "chromium-${base.version}"
      {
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
      }
      ''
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
  description = "Chromium with slim GStreamer deps; en-US locales only, no Vulkan validation layer.";
  image = "repo.slopkit.dev/chromium:latest";
  # Chromium builds from source here (about an hour) and wants more disk than
  # the CI runner has, so `rig publish --all` leaves this layer out, together
  # with every catalog entry that composes it. Publish it by name on a
  # machine with the disk for the build:
  #   rig publish repo.slopkit.dev/layers/chromium:latest
  publish = false;

  packages = [
    chromium
  ];
}
