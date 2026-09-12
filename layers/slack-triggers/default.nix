# Slack trigger provider — webhook ingress (HMAC v0 signing).
{ lib, ... }:
{
  agent.layers.slack-triggers = {
    enable = lib.mkDefault false;
    description = "Slack webhook trigger provider: HMAC v0 auth, event kinds, /webhooks/slack route.";
    depends = [ ];

    secrets.SLACK_SIGNING_SECRET = {
      description = "Slack app signing secret used to verify webhook HMAC signatures";
      required = true;
      secret = true;
    };

    triggerProvider = {
      id = "slack";
      auth = {
        env = "SLACK_SIGNING_SECRET";
        # Slack's contract is HMAC only — no shared-token header.
        header = null;
        hmac = {
          header = "x-slack-signature";
          algorithm = "sha256";
          prefix = "v0=";
          message = "v0:{{headers.x-slack-request-timestamp}}:{{body}}";
        };
      };
      routes = [{ path = "webhooks/slack"; }];
      kinds = {
        url_verification = {
          match.payload.type = "url_verification";
          respond = {
            contentType = "application/json";
            body = ''{"challenge":"{{payload.challenge}}"}'';
          };
        };
        app_mention = {
          match.payload."event.type" = "app_mention";
          dedup.header = null;
          dedup.payload = "event_id";
        };
        message = {
          match.payload."event.type" = "message";
          dedup.header = null;
          dedup.payload = "event_id";
        };
        reaction_added = {
          match.payload."event.type" = "reaction_added";
          dedup.header = null;
          dedup.payload = "event_id";
        };
      };
    };
  };
}
