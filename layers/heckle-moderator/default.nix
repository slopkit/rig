# Heckle moderator — an ACP service that judges one held comment per turn.
#
# It is not a general harness: one model request with no tools, then the
# service (not the model) checks the answer, signs it and posts it. The model
# never sees a secret or the callback URL.
{ pkgs, ... }:
{
  description = "Judges a held Heckle comment with one tool-less model call and posts the signed verdict.";

  packages = [ pkgs.python3 ];

  secrets.HECKLE_CALLBACK_SECRET = {
    description = "Secret verdicts to Heckle are signed with (not the one Heckle signs its webhooks with)";
    required = true;
    secret = true;
  };

  sandbox.network.allow = [ { domain = "heckle.slopkit.dev"; } ];

  services.heckle-moderator = {
    command = [
      "python3"
      "-I"
      "./harness/heckle-moderator/moderate.py"
    ];
    # The only origin a verdict is ever posted to. An agent for another Heckle
    # overlays it (`agent.services.heckle-moderator.env`).
    env.HECKLE_ORIGIN = "https://heckle.slopkit.dev";
    work.kind = "acp";
  };

  files = {
    "harness/heckle-moderator/moderate.py".source = ./moderate.py;
    "harness/heckle-moderator/instructions.md".source = ./instructions.md;
  };

  # The composed model provider, as moderate.py reads it.
  materializeGenerator =
    { lib, models, ... }:
    let
      parts = lib.splitString "/" (
        if models.default == null then
          throw "heckle-moderator layer: compose a model provider layer with a default model"
        else
          models.default
      );
      provider = models.providers.${lib.head parts};
    in
    {
      files."harness/heckle-moderator/model.json" =
        if provider.kind != "openai-compatible" then
          throw "heckle-moderator layer: unsupported model kind '${provider.kind}'"
        else
          builtins.toJSON {
            inherit (provider) baseURL apiKeyEnv;
            model = lib.concatStringsSep "/" (lib.tail parts);
          }
          + "\n";
    };
}
