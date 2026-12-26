# Slim GStreamer graph for the chromium layer.
# Drops runtime edges Chromium never needs for headless automation:
# - gstreamer → python3 (doc-cache helper shebang only)
# - gst-plugins-bad → flite, wildmidi/freepats, AJA, chromaprint, GPL codecs
_final: prev:
let
  inherit (prev) lib;
  dropBadPlugins = [
    "flite"
    "wildmidi"
    "chromaprint"
  ];
in
{
  gst_all_1 = prev.gst_all_1.overrideScope (
    _gfinal: gprev: {
      gstreamer = gprev.gstreamer.overrideAttrs (old: {
        # Keep the path (gst-plugins-* meson looks it up) but drop the Python shebang.
        postInstall = (old.postInstall or "") + ''
          printf '%s\n' '#!${prev.runtimeShell}' 'exit 0' \
            > "$out/libexec/gstreamer-1.0/gst-plugins-doc-cache-generator"
          chmod +x "$out/libexec/gstreamer-1.0/gst-plugins-doc-cache-generator"
        '';
        disallowedReferences = (old.disallowedReferences or [ ]) ++ [ prev.python3 ];
      });

      gst-plugins-bad =
        (gprev.gst-plugins-bad.override {
          ajaSupport = false;
          enableGplPlugins = false;
        }).overrideAttrs
          (old: {
            buildInputs = builtins.filter (
              p:
              p != null && !(builtins.elem (lib.getName p) dropBadPlugins)
            ) (old.buildInputs or [ ]);
            mesonFlags = (old.mesonFlags or [ ]) ++ map (n: lib.mesonEnable n false) dropBadPlugins;
          });
    }
  );
}
