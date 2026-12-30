{
  description = "The product's own flake. A published archive of the layer is this whole tree, read here.";
  outputs = _: {
    layer = import ./rig/layers/parrot;
  };
}
