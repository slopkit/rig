{ lib, pkgs, ... }:
let
  preload = pkgs.callPackage ./preload { };
in
{
  config.agent.layers.secretGuard = {
    enable = lib.mkDefault false;
    description = "Fake SecretSpec values in the agent; swap reals at exec and OpenSSL write.";
    # OpenCode and Claude Code ship as Bun `--compile` binaries linked against a
    # static BoringSSL, so the LD_PRELOAD wrap cannot rewrite their own TLS.
    # Their tools and stdout still go through the exec/stdio wrap. Flue runs on
    # a dynamic libssl and stays off this list.
    # See docs/superpowers/research/2026-09-12-secret-guard-harness-stacks.md
    privileged = [
      "harness:opencode"
      "service:opencode"
      "harness:claude"
    ];
    packages = [ preload ];
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
    skills = [
      {
        # Skill ids stay kebab-case: the Agent Skills `name:` must be lowercase
        # and match the installed `skills/<name>/` directory.
        name = "secret-guard";
        path = ./SKILL.md;
      }
    ];
  };
}
