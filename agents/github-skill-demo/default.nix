# Agent that materializes a sha256-pinned GitHub skill (Nix-only).
{ layers, ... }:
{
  agent = {
    name = "github-skill-demo";
    description = "Demonstrates Nix-fetched GitHub skills with rev + sha256 pin.";
    compose = [
      layers."secret-guard"
      layers."github-skill"
    ];
  };
}
