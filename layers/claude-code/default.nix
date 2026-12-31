# Layer: Claude Code harness runtime — the `claude` CLI, the Claude Agent SDK
# ACP adapter, a warm ACP session service and a `claude` terminal.
# `modules/harness/claude.nix` still generates `.claude/settings.json`, hooks
# and skill links for every agent; this layer adds only the runtime pieces.
{ lib, pkgs, ... }:
let
  # `claude-code` is unfree in nixpkgs. Allow exactly that package instead of
  # asking every consumer to set `allowUnfree`. Same nixpkgs and same
  # derivations as `pkgs`; only the license gate differs.
  claudePkgs = import pkgs.path {
    system = pkgs.stdenv.hostPlatform.system;
    config.allowUnfreePredicate = pkg: lib.getName pkg == "claude-code";
  };
  # `claude-agent-acp` wraps itself with CLAUDE_CODE_EXECUTABLE pointing at
  # this `claude`, so the adapter and the terminal run the same CLI. The SDK's
  # own native CLI (an optional npm dependency, about 300 MB) is never run, so
  # it does not ship.
  claude = claudePkgs.claude-code;
  adapter = claudePkgs.claude-agent-acp.overrideAttrs (old: {
    postInstall = (old.postInstall or "") + ''
      rm -rf "$out"/lib/node_modules/@agentclientprotocol/claude-agent-acp/node_modules/@anthropic-ai/claude-agent-sdk-*
    '';
  });
in
{
  description = "Claude Code harness: claude CLI, claude-agent-acp session service, and a claude terminal. CLAUDE_CODE_OAUTH_TOKEN or ANTHROPIC_API_KEY from secretspec.";
  packages = [
    claude
    adapter
  ];
  materializeGenerator = import ./files.nix;

  # SecretSpec has no "one of" constraint, so both are optional and
  # `harness/claude/acp.sh` refuses to start without either (or a login the
  # terminal stored in ~/.claude/.credentials.json).
  secrets = {
    CLAUDE_CODE_OAUTH_TOKEN = {
      description = "Claude subscription token from `claude setup-token`. Set this or ANTHROPIC_API_KEY.";
      secret = true;
    };
    ANTHROPIC_API_KEY = {
      description = "Anthropic API key (https://console.anthropic.com). Set this or CLAUDE_CODE_OAUTH_TOKEN.";
      secret = true;
    };
  };

  sandbox = {
    network.allow = [
      { domain = "api.anthropic.com"; }
      { domain = "*.anthropic.com"; }
      { domain = "claude.ai"; }
      { domain = "*.claude.ai"; }
    ];
    fs.writeAllow = [
      "/workspace"
      "/home/agent"
    ];
  };

  # Warm ACP service: JSON-RPC on stdio, so no `ready` probe. The runtime sends
  # `initialize` and `session/new` when it starts the service, and
  # `session/load` with the id from acp-session.json after a restart
  # (claude-agent-acp advertises `loadSession`).
  services.claude = {
    command = [
      "bash"
      "./harness/claude/acp.sh"
    ];
    work = {
      kind = "acp";
    };
  };
  tty = {
    command = [
      "bash"
      "./harness/claude/tty.sh"
    ];
    service = "claude";
  };
  files."harness/claude/acp.sh".source = ./acp.sh;
  files."harness/claude/tty.sh".source = ./tty.sh;
}
