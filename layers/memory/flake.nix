{
  description = "rig layer: memory — the mem service and `ask` (a shared memory-ask session), wired into Flue";
  outputs = _: {
    layer = import ./default.nix;
  };
}
