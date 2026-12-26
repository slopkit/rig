{
  description = "rig layer: heckle-moderator — judges held Heckle comments and posts signed verdicts";
  outputs = _: {
    layer = import ./default.nix;
  };
}
