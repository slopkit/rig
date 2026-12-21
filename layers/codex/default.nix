{ pkgs, ... }:
{
  description = "Codex harness: the codex CLI, a codex-acp ACP session service, and credentials from OPENAI_API_KEY or CODEX_AUTH.";
  # Both pinned by the flake's nixpkgs. codex-acp is the ACP project's
  # TypeScript adapter; it runs `codex app-server` from this same `codex`
  # (nixpkgs sets CODEX_PATH), which is also the tty.
  packages = [
    pkgs.codex
    pkgs.codex-acp
  ];
  # auth.json (refreshed in place), conversations (`session/load` reads
  # ~/.codex/sessions), config and history.
  lifecycle.keepPaths = [ "~/.codex" ];
  # One of the two is needed; acp.sh turns either into ~/.codex/auth.json,
  # which is the only place codex-acp reads credentials from.
  secrets = {
    OPENAI_API_KEY = {
      description = "OpenAI API key (https://platform.openai.com/api-keys)";
      required = false;
      secret = true;
    };
    CODEX_AUTH = {
      description = "Contents of ~/.codex/auth.json after `codex login` (ChatGPT plan). Wins over OPENAI_API_KEY.";
      required = false;
      secret = true;
    };
  };
  sandbox.network.allow = [
    { domain = "api.openai.com"; }
    { domain = "auth.openai.com"; }
    { domain = "chatgpt.com"; }
    { domain = "*.chatgpt.com"; }
  ];
  services.codex = {
    command = [
      "bash"
      "./harness/codex/acp.sh"
    ];
    # A box has no browser: hide the ChatGPT browser login from authMethods.
    env.NO_BROWSER = "1";
    # stdio only, no port to probe.
    work = {
      kind = "acp";
    };
  };
  # The native TUI. It shares ~/.codex with the service but not its live
  # conversation: codex has no attach to a running ACP session.
  tty.command = [
    "bash"
    "./harness/codex/tty.sh"
  ];
  files."harness/codex/acp.sh".source = ./acp.sh;
  files."harness/codex/tty.sh".source = ./tty.sh;
}
