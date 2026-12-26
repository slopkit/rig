# Agent: heckle-moderator — judges comments Heckle held and posts a signed verdict.
#
# No harness, shell or tool layer: the session holds one Python process. It
# does not compose secret-guard, because that process signs with the real
# callback secret and nothing else runs next to it.
{ layers, ... }:
{
  agent = {
    name = "heckle-moderator";
    description = "Releases, hides or leaves a website comment Heckle held. One model call, no tools.";
    compose = [
      layers.deepseek
      layers.heckle-triggers
      layers.heckle-moderator
    ];

    triggers.moderate = {
      provider = "heckle";
      kind = "comment_held";
      # The raw body, which the service parses. A template that spelled out the
      # fields would let a comment write its own.
      prompt = ./prompts/moderate.md;
      session = "{{payload.id}}";
    };

    # A session serves one comment: end it a minute after its verdict, and
    # delete it with every copy of the comment 30 days after that turn.
    lifecycle = {
      idleTimeoutMs = 60000;
      recycleAfterMs = 60000;
      retentionMs = 2592000000;
    };
  };
}
