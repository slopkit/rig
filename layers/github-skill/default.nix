# Example layer: GitHub skill pinned by rev + sha256 (Nix fetchFromGitHub).
{ lib, ... }:
{
  agent.layers."github-skill" = {
    enable = lib.mkDefault false;
    description = "Pinned GitHub skill via pkgs.fetchFromGitHub (rev + sha256).";
    skills = [
      {
        name = "find-skills";
        repo = "vercel-labs/skills";
        skill = "find-skills";
        rev = "435076e78988e1e6ec40d00b0b1d76bdbbc5419a";
        hash = "sha256-qD+gGPYjgbArf1Nz5rtlJVCS/2KNTuspag/B079l014=";
      }
    ];
  };
}
