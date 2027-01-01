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
    # Not layers.git: t3-env brings a `git` of its own.
    compose = [
      layers.shell
      layers."unix-tools"
      layers."fhs-loader"
      layers."t3-env"
    ];
    # T3's server runs between logins and the home holds the user's
    # worktrees: never archive or recycle it (0 = never), and should an
    # operator recycle it anyway, keep the home.
    lifecycle.idleTimeoutMs = 0;
    lifecycle.recycleAfterMs = 0;
    lifecycle.persistentHome = true;
  };
}
