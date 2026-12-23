# Agent: the home session T3 Code desktop's SSH launcher lands in.
#
# No harness: T3's server (from the launcher's release archive) runs here and
# starts `rig acp` per thread; the agent of each thread is picked in T3's
# model picker and runs in its own session. The hosted runner's `[acp] agents`
# catalog leaves this agent out; the SSH login resolves it by name.
{ layers, ... }:
{
  agent = {
    name = "t3-env";
    description = "Home session for T3 Code over SSH: T3's server with rig as its Rig provider.";
    compose = [
      layers.shell
      layers.git
      layers."unix-tools"
      layers."fhs-loader"
      layers."t3-env"
    ];
    # T3's server runs between logins; archiving or recycling the session
    # would kill it. TODO(t3-hosted-env): set both to 0 ("never") and
    # `persistentHome = true;` once modules/agent/options.nix accepts 0 and
    # declares lifecycle.persistentHome. Until then 0 is rejected (positive
    # ints) and would archive at once in the runtime, so use about 100 years.
    lifecycle.idleTimeoutMs = 3155760000000;
    lifecycle.recycleAfterMs = 3155760000000;
  };
}
