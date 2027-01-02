{
  description = "Another project that takes the product's layer as an input and builds an agent with it";

  inputs = {
    rig.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main";
    nixpkgs.follows = "rig/nixpkgs";
    parrot.url = "git+https://example.com/product?dir=rig/layers/parrot";
  };

  # With the engine's functions, not `rig.lib.workspace`: the product's own
  # workspace covers that one.
  outputs =
    {
      rig,
      nixpkgs,
      parrot,
      ...
    }:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;
      engine = rig.lib.forPkgs pkgs;
      layerModules = {
        inherit (rig.layers) base git deepseek;
        parrot = parrot.layer;
      };
      # The product's agent, so that both workspaces have to give the same image.
      agentModule = import (parrot.sourceInfo.outPath + "/rig/agents/parrot");
    in
    {
      packages.x86_64-linux = {
        agent = rig.lib.materializeAgent { inherit pkgs layerModules agentModule; };
        agent-root = engine.sessionRootAgent { inherit layerModules agentModule; };
        layer-root = engine.sessionRootLayer {
          inherit layerModules;
          name = "parrot";
        };
      };
      catalog = engine.eval {
        inherit layerModules;
        name = "parrot";
        mode = "layer";
      };
    };
}
