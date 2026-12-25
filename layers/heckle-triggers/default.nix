# Heckle trigger provider — webhook ingress (timestamped HMAC).
_: {
  description = "Heckle webhook trigger provider: HMAC over <timestamp>.<body>, refused after five minutes, /webhooks/heckle route.";

  secrets.HECKLE_WEBHOOK_SECRET = {
    description = "Secret Heckle signs its moderation webhooks with (not the one verdicts are signed with)";
    required = true;
    secret = true;
  };

  triggerProvider = {
    id = "heckle";
    auth = {
      env = "HECKLE_WEBHOOK_SECRET";
      header = null;
      hmac = {
        header = "x-heckle-signature";
        algorithm = "sha256";
        prefix = "sha256=";
        message = "{{headers.x-heckle-timestamp}}.{{body}}";
        timestamp = {
          header = "x-heckle-timestamp";
          toleranceSeconds = 300;
        };
      };
    };
    routes = [ { path = "webhooks/heckle"; } ];
    # Heckle sends one event and names no kind, so this one always matches.
    # The signature covers the time and the body: a replay repeats it, while a
    # comment held again (after an edit) or a re-signed retry does not.
    kinds.comment_held.dedup.header = "x-heckle-signature";
  };
}
