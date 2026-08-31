{
  description = "kit agent: unslop-sample — OpenCode + DeepSeek + unslop + git SSH";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.kit.url = "path:../../modules/agent";
  inputs.kit.inputs.nixpkgs.follows = "nixpkgs";
  inputs.layer-base.url = "path:../../layers/base";
  inputs.layer-git.url = "path:../../layers/git";
  inputs.layer-git-ssh.url = "path:../../layers/git-ssh";
  inputs.layer-unslop.url = "path:../../layers/unslop";
  inputs.layer-deepseek.url = "path:../../layers/deepseek";

  outputs =
    { self
    , nixpkgs
    , kit
    , layer-base
    , layer-git
    , layer-git-ssh
    , layer-unslop
    , layer-deepseek
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = [
        layer-base.kitLayers.base
        layer-git.kitLayers.git
        layer-git-ssh.kitLayers."git-ssh"
        layer-unslop.kitLayers.unslop
        layer-deepseek.kitLayers.deepseek
      ];
      agentModule = import ./default.nix;
    in
    {
      kitAgent = {
        name = "unslop-sample";
        description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
        stack = [ "base" "git" "git-ssh" "unslop" "deepseek" ];
      };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = kit.lib.materializeAgent {
            inherit pkgs layerModules agentModule;
            harness = "";
          };
          opencode = kit.lib.materializeAgent {
            inherit pkgs layerModules agentModule;
            harness = "opencode";
          };
        }
      );
    };
}
