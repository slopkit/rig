# Agent: oracle — holds one corpus in its conversation and answers from it.
#
# Its client (slopkit/smartass) sends the corpus as the first turn and every
# caller's question as a later one, so all of them read one cached prefix. The
# settings below keep that prefix as it was sent and cheap to read again.
{ layers, ... }:
{
  agent = {
    name = "oracle";
    description = "Answers questions from a corpus loaded into its conversation. No tools.";
    compose = [
      layers.opencode
      layers.anthropic
    ];
    disableNativeTools = true;
    models = {
      cacheLifetime = "1h";
      effort = "low";
    };
    conversation = {
      autoCompact = false;
      generateTitle = false;
    };
    # Longer than the cache lifetime, so a question that would still be cheap
    # finds the session running.
    lifecycle.idleTimeoutMs = 5400000;
  };
}
