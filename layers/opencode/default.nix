{ lib, pkgs, ... }:
let
  plugin = import ./plugin.nix { inherit lib pkgs; };
  generate = import ./files.nix;
  pluginVersion = (builtins.fromJSON (builtins.readFile ./plugin/package.json)).dependencies."@opencode-ai/plugin";
  pluginPackageJson = builtins.toJSON {
    name = "opencode-plugin-deps";
    private = true;
    dependencies."@opencode-ai/plugin" = pluginVersion;
  } + "\n";
in
{
  description = "OpenCode harness: CLI, ACP session service, and generated vendor configuration.";
  packages = [ pkgs.opencode plugin ];
  # Runtime session/history state (auth, sessions, message store) under
  # `$HOME`, preserved across archive→recycle. Config and plugins under
  # `~/.config` are re-materialized, not kept.
  lifecycle.keepPaths = [ "~/.local/share/opencode" ];
  materializeGenerator = args:
    let generated = generate args;
    in generated // {
      files = generated.files // {
        ".config/opencode/package.json" = pluginPackageJson;
        ".opencode/package.json" = pluginPackageJson;
      };
      sourceFiles = generated.sourceFiles // {
        ".config/opencode/package-lock.json" = ./plugin/package-lock.json;
        ".opencode/package-lock.json" = ./plugin/package-lock.json;
      };
      copies = {
        ".config/opencode/node_modules" = "${plugin}/lib/node_modules";
        ".opencode/node_modules" = "${plugin}/lib/node_modules";
      };
      initCapture = [
        ".config/opencode"
        ".opencode"
        ".cache/opencode"
      ];
    };
  services.opencode = {
    command = [ "bash" "./harness/opencode/acp.sh" ];
    env.OPENCODE_ACP_LISTEN = "127.0.0.1:4096";
    ready = { tcp = "127.0.0.1:4096"; timeoutMs = 60000; };
    work = { kind = "acp"; };
  };
  tty = {
    command = [ "bash" "./harness/opencode/tty.sh" ];
    service = "opencode";
  };
  files."harness/opencode/acp.sh".source = ./acp.sh;
  files."harness/opencode/tty.sh".source = ./tty.sh;
}
