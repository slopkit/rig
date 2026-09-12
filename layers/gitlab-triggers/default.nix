# GitLab trigger provider — webhook ingress (shared token header).
{ lib, ... }:
{
  agent.layers.gitlab-triggers = {
    enable = lib.mkDefault false;
    description = "GitLab webhook trigger provider: x-gitlab-token auth, X-Gitlab-Event kinds, /webhooks/gitlab/:trigger route.";
    depends = [ ];

    secrets.GITLAB_WEBHOOK_TOKEN = {
      description = "GitLab webhook secret token (configured per webhook in GitLab)";
      required = true;
      secret = true;
    };

    triggerProvider = {
      id = "gitlab";
      auth = {
        env = "GITLAB_WEBHOOK_TOKEN";
        header = "x-gitlab-token";
        hmac = null;
      };
      routes = [{ path = "webhooks/gitlab/:trigger"; }];
      kinds = {
        merge_request = {
          match.headers."x-gitlab-event" = "Merge Request Hook";
          dedup.header = "x-gitlab-event-uuid";
          dedup.payload = null;
        };
        push = {
          match.headers."x-gitlab-event" = "Push Hook";
          dedup.header = "x-gitlab-event-uuid";
          dedup.payload = null;
        };
        issue = {
          match.headers."x-gitlab-event" = "Issue Hook";
          dedup.header = "x-gitlab-event-uuid";
          dedup.payload = null;
        };
        note = {
          match.headers."x-gitlab-event" = "Note Hook";
          dedup.header = "x-gitlab-event-uuid";
          dedup.payload = null;
        };
        pipeline = {
          match.headers."x-gitlab-event" = "Pipeline Hook";
          dedup.header = "x-gitlab-event-uuid";
          dedup.payload = null;
        };
      };
    };
  };
}
