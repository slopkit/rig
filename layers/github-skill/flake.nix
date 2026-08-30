{
  description = "kit layer: github-skill — pinned fetchFromGitHub skill (rev + sha256)";
  outputs = { self, ... }: {
    kitLayers."github-skill" = import ./default.nix;
    kitLayerMeta."github-skill" = {
      name = "github-skill";
      description = "Pinned GitHub skill via pkgs.fetchFromGitHub (rev + sha256).";
      depends = [ ];
    };
  };
}
