# Agent that materializes a sha256-pinned GitHub skill (Nix-only).
{ ... }:
{
  agent = {
    name = "github-skill-demo";
    description = "Demonstrates Nix-fetched GitHub skills with rev + sha256 pin.";
    stack = [ "secretGuard" "github-skill" ];
    layers = {
      secretGuard.enable = true;
      "github-skill".enable = true;
    };
  };
}
