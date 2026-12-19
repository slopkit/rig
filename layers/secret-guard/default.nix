{ lib, layers, pkgs, ... }:
let
  preload = pkgs.callPackage ./preload { };
in
{

    description = "Fake SecretSpec values in the agent; swap reals at exec and OpenSSL write.";
    # OpenCode and Claude Code ship as Bun `--compile` binaries linked against a
    # static BoringSSL, so the LD_PRELOAD wrap cannot rewrite their own TLS.
    # Their tools and stdout still go through the exec/stdio wrap. Flue runs on
    # a dynamic libssl and stays off this list. `service:claude` is the
    # claude-code layer's ACP adapter: Node itself, but it spawns the Bun
    # `claude` binary, which inherits the adapter's env.
    # The codex service writes its secrets into ~/.codex/auth.json, where no
    # wrap can swap a fake back.
    # See docs/superpowers/research/2026-09-12-secret-guard-harness-stacks.md
    privileged = [
      "harness:opencode"
      "service:opencode"
      "service:codex"
      "harness:claude"
      "service:claude"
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
}
