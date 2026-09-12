{ lib, pkgs, ... }:
let
  preload = pkgs.callPackage ./preload { };
in
{
  config.agent.layers.secret-guard = {
    enable = lib.mkDefault false;
    description = "Fake SecretSpec values in the agent; swap reals at exec and OpenSSL write.";
    privileged = [
      "harness:opencode"
      "harness:claude"
    ];
    packages = [ preload ];
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
    skills = [
      {
        name = "secret-guard";
        path = ./SKILL.md;
      }
    ];
  };
}
