# Layer: ask — one MCP tool, `ask {corpus, question}`, as a session service. An
# oracle (agents/oracle) that has read a product's docs and `--help` answers, so
# this agent does not read them itself. slopkit/smartass is the service.
#
# It serves MCP at 127.0.0.1:7344/mcp. The address is a template: the runtime
# rebinds it per session, in each service's env (rig `rebind_services`), so a
# harness reads it from its env (ASK_MCP_URL) and never hardcodes it. The harness
# says who asks with the headers x-smartass-role, x-smartass-session and
# x-smartass-session-name; without them the oracle takes the agent's word.
#
# `ask` needs SMARTASS_TOKEN: a rig JWT limited to the oracle agent, from
#   rig token mint --label ask --scope session:create --scope acp --agent oracle
# with the oracle's key in its bag (`rig token secrets set <id>
# ANTHROPIC_API_KEY`), and the runtime's URL (SMARTASS_RUNTIME_URL, else
# RIG_RUNTIME_URL). Every session with the same token shares the same oracles,
# and can read what the others asked them. It can read the key as well, since a
# token that may prompt a session may open a shell in it: use a key made for
# this, with a spending limit. Where egress is enforced, the agent
# allows the runtime's host. Without the token the service offers no tool.
#
# SMARTASS_CORPORA says what can be asked about: NAME=URL pairs separated by
# spaces, each URL where the product's release publishes its snapshot.
{ pkgs, ... }:
let
  smartassFlake = builtins.getFlake "git+https://gitlab.techtailors.net/slopkit/smartass?ref=main&rev=c9c2d3507167b09c529ee22c065bfe5616fbc8b6";
  smartass = smartassFlake.packages.${pkgs.stdenv.hostPlatform.system}.smartass;
  service = pkgs.writeShellApplication {
    name = "ask-service";
    runtimeInputs = [ smartass ];
    text = ''exec smartass mcp --optional --http "$ASK_LISTEN"'';
  };
  corpus =
    name:
    "${name}=https://gitlab.techtailors.net/api/v4/projects/slopkit%2F${name}/packages/generic/smartass-${name}";
in
{
  description = "The `ask` tool, for any harness: questions about a product's docs and CLI help, answered by a shared oracle that has read them.";

  packages = [
    smartass
    service
  ];

  secrets = {
    SMARTASS_TOKEN = {
      description = "Rig JWT for `ask`: session:create and acp, limited to the oracle agent, its bag holding ANTHROPIC_API_KEY";
      required = false;
      secret = true;
    };
    SMARTASS_RUNTIME_URL = {
      description = "Rig runtime the oracles run on (default RIG_RUNTIME_URL)";
      required = false;
    };
  };

  services.ask = {
    command = [ "ask-service" ];
    env = {
      ASK_LISTEN = "127.0.0.1:7344";
      SMARTASS_CORPORA = builtins.concatStringsSep " " (
        map corpus [
          "mem"
          "pot"
          "rig"
        ]
      );
    };
    ready = {
      tcp = "127.0.0.1:7344";
      timeoutMs = 30000;
    };
  };

  sandbox.network.allow = [ { domain = "gitlab.techtailors.net"; } ];
}
