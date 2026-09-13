{
  description = "rig agent: slack-agent — Slack mentions, eyes, DeepSeek, slack-send-message";

  # Monorepo: import engine + layers (avoid path: flake inputs / mutable locks).
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self
    , nixpkgs
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = [
        (import ../../layers/base/default.nix)
        (import ../../layers/secretGuard/default.nix)
        (import ../../layers/opencode/default.nix)
        (import ../../layers/deepseek/default.nix)
        (import ../../layers/slack-triggers/default.nix)
        (import ../../layers/slack-mention-reactions/default.nix)
        (import ../../layers/slackChat/default.nix)
      ];
      agentModule = import ./default.nix;
      materialize = { pkgs }:
        (import ../../modules/agent/lib.nix { inherit pkgs; lib = pkgs.lib; }).materializeAgent {
          inherit layerModules agentModule;
        };
      sessionRoot = { pkgs }:
        (import ../../modules/agent/lib.nix { inherit pkgs; lib = pkgs.lib; }).sessionRootAgent {
          inherit layerModules agentModule;
        };
    in
    {
      kitAgent = {
        name = "slack-agent";
        description = "Slack conversation agent: eyes on mention, replies only via slack-send-message.";
        stack = [ "secretGuard" "opencode" "deepseek" "slack-triggers" "slack-mention-reactions" "slackChat" ];
      };

      lib = { inherit materialize sessionRoot; };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = materialize { inherit pkgs; };
          opencode = materialize { inherit pkgs; };
          root = sessionRoot { inherit pkgs; };
        }
      );
    };
}
