{ variables, ... }:
let
  preview =
    (variables.PUSH_PREVIEW or "") == "1"
    || (variables.PUSH_PREVIEW or "") == "true";
  storageSize = if preview then "5Gi" else "20Gi";
in
{
  app = {
    name = "slopkit-rig";
    type = "dockerfile";
    domain = "rig-runtime.slopkit.dev";

    env = {
      RIG_RUNTIME_PLAIN = "1";
      RIG_RUNTIME_PORT = "80";
      RIG_RUNTIME_TOKEN = variables.RIG_RUNTIME_TOKEN;
      RIG_DATA_DIR = "/data";
      GITLAB_HOST = "gitlab.techtailors.net";
      DEEPSEEK_API_KEY = variables.DEEPSEEK_API_KEY;
      SLACK_SIGNING_SECRET = variables.SLACK_SIGNING_SECRET;
      SLACK_BOT_TOKEN = variables.SLACK_BOT_TOKEN;
      # Trigger provider auth: kit-relay POSTs webhooks with x-gitlab-token.
      GITLAB_WEBHOOK_TOKEN = variables.GITLAB_WEBHOOK_TOKEN or
        variables.KIT_WEBHOOK_TOKEN or "";
      SECRETSPEC_PROVIDER = "env";
      # Sessions resolve this from the layer-declared SecretSpec scope (the
      # `gawk` layer needs it to push the dashboard repo). Set it on preview
      # too so the gawk agent-mode review app can push.
      GITLAB_TOKEN = variables.GITLAB_GROUP_ACCESS_TOKEN or
        variables.GITLAB_TOKEN;
    } // (if preview then {} else {
      # Per-role PATs are NOT set here. The kit-relay passes each role's
      # `KIT_TOKEN_<ROLE>` in the trigger request's session env so the agent
      # session, not the shared runtime, holds the credential.
      # In-cluster Postgres (db-operator → postgresql.postgresql.svc).
      # Group FLUE_DATABASE_URL stays @127.0.0.1 for discworld kubectl-postgres-tunnel.
      FLUE_DATABASE_URL =
        "postgres://${variables.FLUE_PG_USER}:${variables.FLUE_PG_PASSWORD}@postgresql.postgresql.svc.cluster.local:5432/${variables.FLUE_PG_DATABASE}?sslmode=disable";
      DATABASE_URL =
        "postgres://${variables.FLUE_PG_USER}:${variables.FLUE_PG_PASSWORD}@postgresql.postgresql.svc.cluster.local:5432/${variables.FLUE_PG_DATABASE}?sslmode=disable";
    });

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
    };
  };
}
