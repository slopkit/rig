{ lib, pkgs, config, ... }:
let
  stack = config.agent.stack;
  layers = config.agent.layers;
  models = lib.foldl'
    (acc: n:
      let m = layers.${n}.models;
      in {
        default = if m.default != null then m.default else acc.default;
        providers = acc.providers // m.providers;
      }
    )
    { default = null; providers = { }; }
    stack;
  tools = lib.foldl' (acc: n: acc // layers.${n}.tools) { } stack;
  hooks = lib.concatMap
    (n: map (h: h // { layer = n; }) layers.${n}.hooks)
    stack;
  disableNativeTools =
    config.agent.disableNativeTools
    || lib.any (n: layers.${n}.disableNativeTools) stack;
  generated = import ./files.nix {
    inherit lib hooks models tools disableNativeTools;
  };
  listen = "127.0.0.1:4096";
  generatedFiles = lib.mapAttrs
    (path: content: { source = pkgs.writeText (baseNameOf path) content; })
    generated.files;
  toolFiles = lib.mapAttrs'
    (name: t: {
      name = ".opencode/tools/${name}.ts";
      value = { source = t.source; };
    })
    tools;
in
{
  agent.layers.opencode = {
    enable = lib.mkDefault false;
    description = "OpenCode harness: CLI, ACP session service, vendor config from composed models/skills/hooks/tools.";
    depends = [ ];
    packages = [ pkgs.opencode ];
    skillLinks = generated.skillLinks;
    services.opencode = {
      command = [ "bash" "./harness/opencode/acp.sh" ];
      env.OPENCODE_ACP_LISTEN = listen;
      ready = { tcp = listen; timeoutMs = 60000; };
      work = { kind = "acp"; };
    };
    files = generatedFiles // toolFiles // {
      "harness/opencode/acp.sh".source = ./acp.sh;
    };
  };
}
