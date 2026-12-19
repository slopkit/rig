{
  description = "rig layer: memory — the mem service and `ask` (a shared memory-ask session)";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}
