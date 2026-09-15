{ pkgs, ... }:
{
  description = "OpenCode harness: CLI, ACP session service, and generated vendor configuration.";
  packages = [ pkgs.opencode ];
  materializeGenerator = import ./files.nix;
  services.opencode = {
    command = [ "bash" "./harness/opencode/acp.sh" ];
    env.OPENCODE_ACP_LISTEN = "127.0.0.1:4096";
    ready = { tcp = "127.0.0.1:4096"; timeoutMs = 60000; };
    work = { kind = "acp"; };
  };
  files."harness/opencode/acp.sh".source = ./acp.sh;
}
