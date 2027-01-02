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
        # `ssh t3@…` opens the caller's T3 home, a session of the t3-env agent.
        # Only the agents named here get what their layers declare in `home`.
        RIG_HOME_LOGINS = "t3=t3-env";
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
        # Agency's `rust-cache` layer: reads the shared cache of compiled Rust
        # code and nothing else. Group CI variable.
        MBX_CACHE_TOKEN = variables.MBX_CACHE_TOKEN or "";
        SLACK_SIGNING_SECRET = variables.SLACK_SIGNING_SECRET;
        SLACK_BOT_TOKEN = variables.SLACK_BOT_TOKEN;
        # Trigger provider auth: kit-relay POSTs webhooks with x-gitlab-token.
        GITLAB_WEBHOOK_TOKEN = variables.GITLAB_WEBHOOK_TOKEN or variables.KIT_WEBHOOK_TOKEN or "";
        # Shared with Heckle (heckle.slopkit.dev), which has the same two values as
        # RIG_WEBHOOK_SECRET and RIG_CALLBACK_SECRET: it signs its webhooks with
        # the first and checks heckle-moderator's verdicts with the second.
        HECKLE_WEBHOOK_SECRET = variables.HECKLE_WEBHOOK_SECRET or "";
        HECKLE_CALLBACK_SECRET = variables.HECKLE_CALLBACK_SECRET or "";
        SECRETSPEC_PROVIDER = "env";
        # Which host variables above reach which sessions. A key is
        # TENANT|REPO: who created the session and the registry repository its
        # layer was actually pulled from (never the agent name a client sends,
        # an upload or a workspace build). `operator` is the administrative
        # token and the runtime's own triggers; `label:agency` every token
        # under Agency's root token (`scripts/rig-child-tokens.ts` in agency
        # mints it as `agency`, its per-role children below it). Any other
        # token that may run these public images gets none of them. A name
        # reaches a session only when its layers declare it, so the agency-*
        # lines hold what any role may get and name no role: which role gets
        # what is decided by its layers, in agency.
        # slack-agent, gawk, memory-ask, deepwriter and airgap-opencode are rig's
        # own and run as the operator (memory-ask sessions on MEM_ASK_TOKEN
        # carry their model key in that token's bag). A role's per-role PAT,
        # in its token's bag or the session env, still wins over GITLAB_TOKEN.
        # GITLAB_WEBHOOK_TOKEN, SLACK_SIGNING_SECRET and HECKLE_WEBHOOK_SECRET
        # are trigger provider secrets: the runtime resolves them (as the
        # operator) to check a webhook and never hands them to a session or a
        # handler. A webhook with no runtime token acts as
        # `trigger:<agent>:<provider>:<route>`, never as the operator, so it
        # gets only what a `trigger:` line below grants: Slack mentions reach
        # slack-agent, and held comments heckle-moderator, without a token.
        # Agency's relays send each role's child token (label:agency); a
        # tokenless agency-* webhook gets nothing.
        # `jwt:db1440…` is the token of the administrator's T3 home
        # (`t3-8c6976e5b541`; `rig token show` prints its label). T3 threads
        # run on it, not as the operator, so they get the model key alone:
        # never the GitLab, Slack or database credentials above. The id
        # changes when that home is deleted and made again.
        RIG_AGENT_RUNTIME_SECRETS = builtins.concatStringsSep ";" [
          "operator|repo.slopkit.dev/agency-*=GITLAB_TOKEN,GITLAB_WEBHOOK_TOKEN,GITLAB_HOST,DEEPSEEK_API_KEY,FLUE_DATABASE_URL,OPENROUTER_API_KEY,HUNT_TOKEN,MBX_CACHE_TOKEN"
          "label:agency|repo.slopkit.dev/agency-*=GITLAB_TOKEN,GITLAB_HOST,DEEPSEEK_API_KEY,FLUE_DATABASE_URL,OPENROUTER_API_KEY,HUNT_TOKEN,MBX_CACHE_TOKEN"
          "operator|repo.slopkit.dev/slack-agent=DEEPSEEK_API_KEY,SLACK_SIGNING_SECRET,SLACK_BOT_TOKEN"
          "trigger:slack-agent:slack:webhooks/slack|repo.slopkit.dev/slack-agent=DEEPSEEK_API_KEY,SLACK_BOT_TOKEN"
          "operator|repo.slopkit.dev/heckle-moderator=DEEPSEEK_API_KEY,HECKLE_WEBHOOK_SECRET,HECKLE_CALLBACK_SECRET"
          "trigger:heckle-moderator:heckle:webhooks/heckle|repo.slopkit.dev/heckle-moderator=DEEPSEEK_API_KEY,HECKLE_CALLBACK_SECRET"
          "operator|repo.slopkit.dev/gawk=DEEPSEEK_API_KEY,GITLAB_TOKEN,GITLAB_HOST"
          "operator|repo.slopkit.dev/memory-ask=DEEPSEEK_API_KEY"
          "operator|repo.slopkit.dev/deepwriter=DEEPSEEK_API_KEY"
          "operator|repo.slopkit.dev/airgap-opencode=DEEPSEEK_API_KEY"
          "jwt:db1440a0557a4e61a01ad92c0bf85591|repo.slopkit.dev/*=DEEPSEEK_API_KEY"
        ];
        # What the administrator's personal homes reach: the operator's own
        # agents, never a hosted tenant's sessions (root labels `hosted/…`).
        RIG_ADMIN_HOME_TENANTS = builtins.concatStringsSep ";" [
          "operator"
          "label:agency"
          "trigger:slack-agent:slack:webhooks/slack"
          "trigger:heckle-moderator:heckle:webhooks/heckle"
        ];
        # Each session has its own firewalled network (the runtime runs as
        # root): private, cluster and node addresses are blocked unless a rule
        # below opens them. Push cannot pass the downward API's status.hostIP,
        # so the node's addresses are listed. GitLab and the registry resolve
        # to omega's ingress (192.168.8.100) inside the pod, which serves every
        # LAN-only host too, so it stays blocked (but for Agency's roles, below):
        # sessions get their public (Cloudflare) addresses instead. Cloudflare caps a request body at
        # 100 MB, so a session cannot push a larger registry layer.
        RIG_SESSION_NET_DENY = "51.255.95.233/32;[2001:41d0:1004:25e9::/64]";
        RIG_SESSION_PUBLIC_DNS = "gitlab.techtailors.net,registry.techtailors.net";
        # Every rule is scoped to the sessions that need it (TENANT|REPO=…, as
        # above); none is global. Agency roles substitute from
        # cache.slopkit.dev (their nix.conf and the devenv layer), which with
        # s3.slopkit.dev resolves to the node: its ingress (80/443) and nothing
        # else on it (kubelet 10250, the API server, NodePorts). Flue's state
        # (FLUE_DATABASE_URL, production only) is Postgres. Every agency-*
        # image may open the port; the password reaches only a role whose
        # layers declare FLUE_DATABASE_URL.
        RIG_SESSION_NET_ALLOW =
          let
            tenants = [
              "operator"
              "label:agency"
            ];
            # Pile's token (code.slopkit.dev). Its Agency roles substitute
            # from the same cache.
            pile = "jwt:4a9a7a4c0850438e9b15cafa6f3db52d";
            scoped = repo: rule: map (tenant: "${tenant}|${repo}=${rule}") tenants;
          in
          builtins.concatStringsSep ";" (
            scoped "repo.slopkit.dev/agency-*" "51.255.95.233/32:tcp:80,443"
            ++ scoped "repo.slopkit.dev/agency-*" "[2001:41d0:1004:25e9::1/128]:tcp:80,443"
            ++ map (rule: "${pile}|repo.slopkit.dev/agency-*=${rule}") [
              "51.255.95.233/32:tcp:80,443"
              "[2001:41d0:1004:25e9::1/128]:tcp:80,443"
            ]
            # Every Agency role may compile, and the Rust cache
            # (mbx-cache.techtailors.net) is behind omega's ingress. This opens
            # every other LAN-only host there to them too: the user's choice of
            # 2027-01-02 (Pile's tester alone before). Do not widen it to other
            # agents or to hosted tenants without asking. The /32 also lets the
            # session look up names that point there.
            ++ map (tenant: "${tenant}|repo.slopkit.dev/agency-*=192.168.8.100/32:tcp:443") (
              tenants ++ [ pile ]
            )
            ++ (
              if preview then
                [ ]
              else
                scoped "repo.slopkit.dev/agency-*" "postgresql.postgresql.svc.cluster.local.:tcp:5432"
            )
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
            # Deleted sessions keep their transcript for 190 days (GET
            # /v1/transcripts/{id}): `mem evaluate` grades agency sessions after
            # their MR merges or closes, and audits of agent work read six
            # months back. Review apps keep none.
            RIG_TRANSCRIPT_RETENTION_MS = "16416000000";
            # Readers of that route and of nothing else: the group CI variable
            # (masked, protected), comma-separated. Empty: the runtime token only.
            RIG_TRANSCRIPT_TOKENS = variables.RIG_TRANSCRIPT_TOKENS or "";
            # The built-in SSH server, for T3 Code's `t3` login and
            # `ssh -p 2222 <session>@ssh.slopkit.dev`. Port 2222 on agentix
            # reaches it through Traefik's `ssh` entry point (nix-configs
            # kubenix/services/rig-ssh.nix); the host's sshd keeps 22. Review
            # apps have no TCP route.
            RIG_SSH_LISTEN = "0.0.0.0:2222";
            # Advertised in /.well-known/rig. Without it the runtime names its
            # public host, which Cloudflare proxies and SSH cannot cross.
            RIG_SSH_PUBLIC = "ssh.slopkit.dev:2222";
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
