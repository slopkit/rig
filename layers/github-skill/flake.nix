{
  description = "rig layer: github-skill — pinned fetchFromGitHub skill (rev + sha256)";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}
