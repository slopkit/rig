# Layer: airgap-base — cuts a model off from everything but the conversation.
#
# The airgap agents compose it with a harness, to test what a prompt does by
# itself. The model gets no tool, so it reaches no file, shell or network, and
# no text of the harness's. The harness process still runs in a session and
# calls the model's API.
_: {
  description = "No tools, no system prompt, no compaction, no title call: the model gets the conversation and nothing else.";
  disableNativeTools = true;
  conversation = {
    systemPrompt = "";
    autoCompact = false;
    generateTitle = false;
  };
}
