# GitLab trigger provider — webhook ingress (shared token header).
{ ... }:
{
    description = "GitLab webhook trigger provider: x-gitlab-token auth, X-Gitlab-Event kinds, /webhooks/gitlab/:trigger route.";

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
      };
      routes = [{ path = "webhooks/gitlab/:trigger"; }];
      kinds = {
        merge_request = {
          match.headers."x-gitlab-event" = "Merge Request Hook";
          dedup.header = "x-gitlab-event-uuid";
        };
        push = {
          match.headers."x-gitlab-event" = "Push Hook";
          dedup.header = "x-gitlab-event-uuid";
        };
        issue = {
          match.headers."x-gitlab-event" = "Issue Hook";
          dedup.header = "x-gitlab-event-uuid";
        };
        note = {
          match.headers."x-gitlab-event" = "Note Hook";
          dedup.header = "x-gitlab-event-uuid";
        };
        pipeline = {
          match.headers."x-gitlab-event" = "Pipeline Hook";
          dedup.header = "x-gitlab-event-uuid";
        };
      };
    };
}
