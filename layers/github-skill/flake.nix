{
  description = "rig layer: github-skill — pinned fetchFromGitHub skill (rev + sha256)";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}
