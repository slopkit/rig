# Chromium only — slim GStreamer closure for agent-browser and other browser layers.
{ lib, pkgs, ... }:
let
  slimPkgs = pkgs.extend (import ./slim-gst-overlay.nix);
in
{
  agent.layers.chromium = {
    enable = lib.mkDefault false;
    description = "Chromium browser with a trimmed GStreamer dependency closure.";
    image = "repo.slopkit.dev/chromium:latest";
    depends = [ ];

    packages = [
      slimPkgs.chromium
    ];
  };
}
