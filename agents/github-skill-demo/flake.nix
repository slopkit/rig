{
  description = "kit agent: github-skill-demo — sha256-pinned GitHub skill";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.kit.url = "path:../../modules/agent";
  inputs.kit.inputs.nixpkgs.follows = "nixpkgs";
  inputs.layer-github-skill.url = "path:../../layers/github-skill";

  outputs =
    { self
    , nixpkgs
    , kit
    , layer-github-skill
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = [
        layer-github-skill.kitLayers."github-skill"
      ];
      agentModule = import ./default.nix;
    in
    {
      kitAgent = {
        name = "github-skill-demo";
        description = "Demonstrates Nix-fetched GitHub skills with rev + sha256 pin.";
        stack = [ "github-skill" ];
      };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = kit.lib.materializeAgent {
            inherit pkgs layerModules agentModule;
            harness = "";
          };
        }
      );
    };
}
