# Layer: Claude Code harness runtime — the `claude` CLI, the Claude Agent SDK
# ACP adapter, a warm ACP session service and a `claude` terminal.
# `modules/harness/claude.nix` still generates `.claude/settings.json`, hooks
# and skill links for every agent; this layer adds only the runtime pieces.
{ lib, pkgs, ... }:
let
  # `claude-code` is unfree in nixpkgs. Allow exactly that package instead of
  # asking every consumer to set `allowUnfree`. Same nixpkgs as `pkgs`; only
  # the license gate and the source of `claude-code` differ.
  claudePkgs = import pkgs.path {
    system = pkgs.stdenv.hostPlatform.system;
    config.allowUnfreePredicate = pkg: lib.getName pkg == "claude-code";
    overlays = [ fromNpm ];
  };
  # Anthropic's download host refuses some rented servers (403), our own CI
  # ones among them. npm answers them and has the same program from Anthropic,
  # byte for byte, so take it there. The hashes are `dist.integrity` in
  # https://registry.npmjs.org/@anthropic-ai/claude-code-linux-x64/<version>.
  # A version that is not listed comes from the download host, as in nixpkgs.
  npmHashes = {
    "2.1.347" = {
      linux-x64 = "sha512-13ZShVMwoWtibYvT+gl3wEDTiwkFo1sVYtXRWNKirgxkgtxa298K0ycR2L200qy3SGQpaYur4+D7V2FqAKfmSQ==";
      linux-arm64 = "sha512-w43y3GcHNgd0OBGfg5jZHyIqlvEqriCvQ7ky4wiI7H6NAra3kyedCJiqA2iHD5h4NSkMhxoqkFnuzlOZbzglOw==";
    };
  };
  fromNpm = _: prev: {
    claude-code = prev.claude-code.overrideAttrs (
      old:
      let
        inherit (pkgs.stdenv.hostPlatform) node;
        platform = "${node.platform}-${node.arch}";
        hash = npmHashes.${old.version}.${platform} or null;
        tarball = pkgs.fetchurl {
          url = "https://registry.npmjs.org/@anthropic-ai/claude-code-${platform}/-/claude-code-${platform}-${old.version}.tgz";
          inherit hash;
        };
      in
      lib.optionalAttrs (hash != null) {
        # nixpkgs unpacks its source with zstd.
        src = pkgs.runCommand "claude.zst" { nativeBuildInputs = [ pkgs.zstd ]; } ''
          tar -xzOf ${tarball} package/claude | zstd -q -1 -o "$out"
        '';
      }
    );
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
