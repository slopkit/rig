{
  description = "The product's Rig workspace: its layer, and an agent that composes it";

  inputs = {
    rig.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main";
    nixpkgs.follows = "rig/nixpkgs";
    git.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main&dir=layers/git";
    deepseek.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main&dir=layers/deepseek";
  };

  outputs =
    {
      rig,
      nixpkgs,
      git,
      deepseek,
      ...
    }:
    rig.lib.workspace {
      self = ./.;
      inherit
        rig
        nixpkgs
        git
        deepseek
        ;
    };
}
