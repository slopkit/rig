# GitHub trigger provider — webhook ingress (HMAC x-hub-signature-256).
{ lib, ... }:
{
  agent.layers.github-triggers = {
    enable = lib.mkDefault false;
    description = "GitHub webhook trigger provider: HMAC x-hub-signature-256 (sha256=) auth, X-GitHub-Event kinds, /webhooks/github/:trigger route.";
    depends = [ ];

    secrets.GITHUB_WEBHOOK_SECRET = {
      description = "GitHub webhook secret used to verify x-hub-signature-256 HMAC signatures";
      required = true;
      secret = true;
    };

    triggerProvider = {
      id = "github";
      auth = {
        env = "GITHUB_WEBHOOK_SECRET";
        header = null;
        hmac = {
          header = "x-hub-signature-256";
          algorithm = "sha256";
          prefix = "sha256=";
          # GitHub signs the raw request body; the default message is {{body}}.
          message = "{{body}}";
        };
      };
      routes = [{ path = "webhooks/github/:trigger"; }];
      kinds = {
        pull_request = {
          match.headers."x-github-event" = "pull_request";
          dedup.header = "x-github-delivery";
          dedup.payload = null;
        };
        push = {
          match.headers."x-github-event" = "push";
          dedup.header = "x-github-delivery";
          dedup.payload = null;
        };
        issues = {
          match.headers."x-github-event" = "issues";
          dedup.header = "x-github-delivery";
          dedup.payload = null;
        };
        issue_comment = {
          match.headers."x-github-event" = "issue_comment";
          dedup.header = "x-github-delivery";
          dedup.payload = null;
        };
      };
    };
  };
}
