# Layer: memory — an agent's memory as two session services.
#
# - `mem` (slopkit/mem): `mem mcp` serves the memory over MCP — flat-wiki's
#   read/write/grep/list or tiered's write/supersede/forget/recall/grep/log/
#   timeline/history — and the startup digest. Flue reaches it at MEM_MCP_URL.
# - `mem-ask` (ask.mjs): one MCP tool, `ask {question}`, answered by a shared
#   memory-ask session (agents/memory-ask, no tools) that holds a fresh
#   `mem dump` of the shared memory, replaced every MEM_ASK_REFRESH_SECONDS.
#   Flue reaches it at MEM_ASK_MCP_URL.
#
# mem-env.sh picks the store for both: none unless KIT_MEMORY_BACKEND=layer
# (set at session create), then the group's flat-wiki repo, or its tiered
# repo with KIT_MEMORY_SYSTEM=tiered. It needs GITLAB_TOKEN (pushed with),
# GITLAB_HOST and KIT_MEMORY_GROUP from another layer; agency's provides them.
# The agent sets MEM_ROLE and its git identity on `services.mem.env`, and
# MEM_ROLE on `services.mem-ask.env` too (it names the asker to memory-ask).
#
# `ask` needs MEM_ASK_TOKEN: a rig JWT limited to the memory-ask agent, from
#   rig token mint --label memory-ask --scope session:create --scope acp --agent memory-ask
# with the agent's model key in its bag (`rig token secrets set <id>
# DEEPSEEK_API_KEY`), and the runtime's URL (MEM_ASK_RUNTIME_URL, else
# RIG_RUNTIME_URL). Every session that shares the token and the store shares
# one memory-ask session. Where egress is enforced, the agent allows the
# runtime's host. Without them `ask` answers that it is not configured.
{ lib, layers, pkgs, ... }:
let
  # slopkit/mem with `mem dump` and flat-wiki's `grep`.
  memFlake = builtins.getFlake
    "git+https://gitlab.techtailors.net/slopkit/mem?ref=refs/heads/stack/memory-grep-ask&rev=26f3059305a5a7240b068333f965e20339bf829b";
  mem = memFlake.packages.${pkgs.stdenv.hostPlatform.system}.mem;
  memEnv = builtins.readFile ./mem-env.sh;

  memService = pkgs.writeShellApplication {
    name = "mem-service";
    runtimeInputs = [ mem pkgs.git pkgs.coreutils ];
    text = memEnv + builtins.readFile ./service.sh;
  };
  askService = pkgs.writeShellApplication {
    name = "mem-ask-service";
    runtimeInputs = [ mem pkgs.git pkgs.coreutils pkgs.nodejs ];
    text = memEnv + ''
      # One MCP tool, `ask`; see ask.mjs.
      exec node ${./ask.mjs}
    '';
  };
in
{
  description = "Agent memory over MCP: the mem service, and `ask`, answered by a shared memory-ask session that has read the whole memory.";
  compose = [ layers.flue layers.git ];

  packages = [ mem memService askService ];

  secrets = {
    MEM_ASK_TOKEN = {
      description = "Rig JWT for `ask`: session:create and acp, limited to the memory-ask agent, its bag holding the agent's model key";
      required = false;
      secret = true;
    };
    MEM_ASK_RUNTIME_URL = {
      description = "Rig runtime `ask` creates memory-ask sessions on (default RIG_RUNTIME_URL)";
      required = false;
    };
  };

  # Template addresses; the runtime rebinds them per session, in each
  # service's env and in Flue's (rig `rebind_services`).
  services.mem = {
    command = [ "mem-service" ];
    env.MEM_LISTEN = "127.0.0.1:7341";
    ready = { tcp = "127.0.0.1:7341"; timeoutMs = 30000; };
  };
  services.mem-ask = {
    command = [ "mem-ask-service" ];
    env.MEM_ASK_LISTEN = "127.0.0.1:7343";
    ready = { tcp = "127.0.0.1:7343"; timeoutMs = 30000; };
  };

  services.flue.env = {
    MEM_MCP_URL = "http://127.0.0.1:7341/mcp";
    MEM_ASK_MCP_URL = "http://127.0.0.1:7343/mcp";
  };

  sandbox.network.allow = [
    { domain = "gitlab.techtailors.net"; }
  ];
}
