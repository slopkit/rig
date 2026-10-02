{
  description = "rig layer: slack-chat — OpenCode tool slack-send-message";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}
