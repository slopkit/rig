{ variables, ... }:
let
  preview = (variables.PUSH_PREVIEW or "") == "1" || (variables.PUSH_PREVIEW or "") == "true";
  storageSize = if preview then "5Gi" else "20Gi";
  # Push refuses an empty env value, and the protected group secrets
  # (DEEPSEEK_API_KEY, GITLAB_TOKEN, GITLAB_WEBHOOK_TOKEN) never reach an MR
  # pipeline, so every review deploy went red on them. A preview leaves an
  # unset secret out instead; the runtime still starts and answers /healthz,
  # only the features behind that secret are off. Production keeps every key,
  # so a missing secret there still fails the deploy.
  dropEmptyOnPreview =
    env:
    if preview then
      builtins.removeAttrs env (builtins.filter (n: env.${n} == "") (builtins.attrNames env))
    else
      env;
in
{
  app = {
    name = "slopkit-rig";
    type = "dockerfile";
    domain = "rig-runtime.slopkit.dev";

    env = dropEmptyOnPreview (
      {
        RIG_RUNTIME_PLAIN = "1";
        RIG_RUNTIME_PORT = "80";
        RIG_RUNTIME_TOKEN = variables.RIG_RUNTIME_TOKEN;
        RIG_DATA_DIR = "/data";
        # Reported by `/healthz` instead of a version baked into the binary, so a
        # release bump alone does not change the image (see `scripts/deploy-gate.sh`).
        RIG_RELEASE_VERSION = variables.RIG_RELEASE_VERSION or "dev";
        # Drain budget, smaller than the pod's terminationGracePeriodSeconds:
        # turns already running may finish for this long, then session processes
        # get the service window to exit before SIGKILL.
        RIG_SHUTDOWN_TURN_GRACE_MS = "60000";
        RIG_SHUTDOWN_GRACE_MS = "25000";
        GITLAB_HOST = "gitlab.techtailors.net";
        DEEPSEEK_API_KEY = variables.DEEPSEEK_API_KEY or "";
        # Sessions whose agent composes the `openrouter` layer (agency's developer
        # and tester, for free-model demo runs) resolve it from here.
        OPENROUTER_API_KEY = variables.OPENROUTER_API_KEY or "";
        SLACK_SIGNING_SECRET = variables.SLACK_SIGNING_SECRET;
        SLACK_BOT_TOKEN = variables.SLACK_BOT_TOKEN;
        # Trigger provider auth: kit-relay POSTs webhooks with x-gitlab-token.
        GITLAB_WEBHOOK_TOKEN = variables.GITLAB_WEBHOOK_TOKEN or variables.KIT_WEBHOOK_TOKEN or "";
        SECRETSPEC_PROVIDER = "env";
        # Which host variables above reach which sessions. Keys are registry
        # repositories, matched against where a session's layer was actually
        # pulled from (never the agent name a client sends, an upload or a
        # workspace build), and a name reaches a session only when its layers
        # declare it. Only what production images declare and need:
        # agency roles compose `layers.agency` (+ openrouter for developer and
        # tester, hunt for tester); slack-agent, gawk, memory-ask and
        # deepwriter are rig's own. A role's per-role PAT, sent by kit-relay in
        # the session env, still wins over GITLAB_TOKEN.
        RIG_AGENT_RUNTIME_SECRETS = builtins.concatStringsSep ";" [
          "repo.slopkit.dev/agency-*=GITLAB_TOKEN,GITLAB_WEBHOOK_TOKEN,GITLAB_HOST,DEEPSEEK_API_KEY,FLUE_DATABASE_URL"
          "repo.slopkit.dev/agency-developer=OPENROUTER_API_KEY"
          "repo.slopkit.dev/agency-tester=OPENROUTER_API_KEY,HUNT_TOKEN"
          "repo.slopkit.dev/slack-agent=DEEPSEEK_API_KEY,SLACK_SIGNING_SECRET,SLACK_BOT_TOKEN"
          "repo.slopkit.dev/gawk=DEEPSEEK_API_KEY,GITLAB_TOKEN,GITLAB_HOST"
          "repo.slopkit.dev/memory-ask=DEEPSEEK_API_KEY"
          "repo.slopkit.dev/deepwriter=DEEPSEEK_API_KEY"
        ];
        # Each session has its own firewalled network (the runtime runs as
        # root). Push cannot pass the downward API's status.hostIP, so the
        # node's addresses are listed: sessions reach its ingress (80/443:
        # cache.slopkit.dev and s3.slopkit.dev resolve to it) and nothing else
        # on it (kubelet 10250, the API server, NodePorts, node-exporter).
        # GitLab and the registry resolve to 192.168.8.100 inside the pod
        # (tailscale); agency clones over HTTPS only.
        RIG_SESSION_NET_DENY = "51.255.95.233/32;[2001:41d0:1004:25e9::/64]";
        RIG_SESSION_NET_ALLOW = builtins.concatStringsSep ";" (
          [
            "51.255.95.233/32:tcp:80,443"
            "[2001:41d0:1004:25e9::1/128]:tcp:80,443"
            "192.168.8.100/32:tcp:443"
          ]
          # Flue's session state (FLUE_DATABASE_URL), production only.
          ++ (if preview then [ ] else [ "postgresql.postgresql.svc.cluster.local:tcp:5432" ])
        );
        # Sessions resolve this from the layer-declared SecretSpec scope (the
        # `gawk` layer needs it to push the dashboard repo). Set it on preview
        # too so the gawk agent-mode review app can push.
        GITLAB_TOKEN = variables.GITLAB_GROUP_ACCESS_TOKEN or variables.GITLAB_TOKEN or "";
      }
      // (
        if preview then
          { }
        else
          {
            # Per-role PATs are NOT set here. The kit-relay passes each role's
            # `KIT_TOKEN_<ROLE>` in the trigger request's session env so the agent
            # session, not the shared runtime, holds the credential.
            # Deleted sessions keep their transcript for 30 days so `mem evaluate`
            # can grade agency sessions after their MR merges or closes
            # (GET /v1/transcripts/{id}). Review apps keep none.
            RIG_TRANSCRIPT_RETENTION_MS = "2592000000";
            # Readers of that route and of nothing else: the group CI variable
            # (masked, protected), comma-separated. Empty: the runtime token only.
            RIG_TRANSCRIPT_TOKENS = variables.RIG_TRANSCRIPT_TOKENS or "";
            # The `hunt` layer's HUNT_TOKEN: the write token of the hosted Hunt
            # service (hunt-server.slopkit.dev, slopkit/hunt deploy/hunt-server), so
            # the agency tester's `hunt run` fetches Baselines and `hunt upload`
            # publishes the run. Group CI variable, masked and protected.
            HUNT_TOKEN = variables.HUNT_SERVER_TOKEN or "";
            # In-cluster Postgres (db-operator → postgresql.postgresql.svc).
            # Group FLUE_DATABASE_URL stays @127.0.0.1 for discworld kubectl-postgres-tunnel.
            FLUE_DATABASE_URL = "postgres://${variables.FLUE_PG_USER}:${variables.FLUE_PG_PASSWORD}@postgresql.postgresql.svc.cluster.local:5432/${variables.FLUE_PG_DATABASE}?sslmode=disable";
            DATABASE_URL = "postgres://${variables.FLUE_PG_USER}:${variables.FLUE_PG_PASSWORD}@postgresql.postgresql.svc.cluster.local:5432/${variables.FLUE_PG_DATABASE}?sslmode=disable";
          }
      )
    );

    # Production must stay 20Gi (fast-essential cannot expand). Preview is 5Gi
    # in a unique slopkit-rig-rev-* namespace; stop_review deletes that namespace.
    storage.enable = true;
    storage.size = storageSize;
    storage.path = "/data";

    replicas = 1;

    components.relay = {
      dockerfile = "Dockerfile";
      port = 80;
      prefix = [ "/" ];
      healthPath = "/healthz";
      privileged = true;
      storage.enable = true;
      storage.size = storageSize;
      storage.path = "/data";
      # Turn drain (60s) + service drain (25s) must fit inside the pod's grace
      # window, or kubelet SIGKILLs the runtime before it finishes draining and
      # an in-flight turn dies with no replay.
      deploy.terminationGracePeriodSeconds = 120;
    };
  };
}
