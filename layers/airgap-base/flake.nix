{
  description = "rig layer: airgap-base — the conversation and nothing else";
  outputs =
    { ... }:
    {
      layer = import ./default.nix;
    };
}
