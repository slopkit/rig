# Agent that materializes a sha256-pinned GitHub skill (Nix-only).
{ ... }:
{
  agent = {
    name = "github-skill-demo";
    description = "Demonstrates Nix-fetched GitHub skills with rev + sha256 pin.";
    stack = [ "secret-guard" "github-skill" ];
    layers = {
      "secret-guard".enable = true;
      "github-skill".enable = true;
    };
  };
}
