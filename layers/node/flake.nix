{
  description = "rig layer: node — Node.js, Bun, and JS/TS tooling";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}
