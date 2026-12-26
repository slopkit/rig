{
  description = "rig layer: node — Node.js, Bun, and JS/TS tooling";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}
