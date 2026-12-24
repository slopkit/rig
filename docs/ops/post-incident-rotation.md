# Post-incident rotation: rig-runtime.slopkit.dev

Until the session-privilege fix (2026-12), a session on the shared runtime ran
as uid 0 in the privileged runtime pod (`agentix`, namespace `slopkit-rig`,
deployment `relay`). Any session could read every process's environment (all
of `slopkit-rig-env`) and `/data`: the runner identity key, every token
record, and every session's stored env, which holds what kit-relay and
kit-relay-cloud handed their sessions. Assume all of it was read and anything
in `/data` may have been written. This runbook rotates **every** secret that
reached the pod, and it runs in a fixed order:

0. Prerequisites: code, OpenBao policy, the hosted-tenant migration.
1. Deploy: agency, then rig straight after. Then the `/proc` probe (§ 7),
   which must pass before § 2.
2. Rotate the pod secrets.
3. Rotate the runner identity key and the durable token file, then re-mint.
4. The webhook secret and the GitLab hooks.
5. Log every machine in again, and check no old token is left.
6. Audit `/data` and the node.
7. Check, and the `/proc` probe.

Never put a secret on a command line, where `ps` and the shell history see it.
Each value lives in a file in a private temporary directory; `curl` reads
headers with `-H @file` and bodies with `--data-binary @file`, never
`$(cat …)` in an argument. Delete the directory at the end.

```sh
umask 077; work="$(mktemp -d)"
rand() { od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$work/$1"; }   # 32 random bytes, hex
rand admin; rand hook; rand transcript
printf 'Authorization: Bearer %s\n' "$(cat "$work/admin")" > "$work/admin.h"   # printf is a builtin: no process sees it
k() { kubectl --context agentix "$@"; }
```

Every new secret is 32 random bytes. That is not only hygiene: the runtime
refuses any session env value that **contains** a runtime secret of 8 bytes or
more (`carries_secret`), as a substring and base64- or percent-encoded. A weak
secret such as `gitlab-webhook` would refuse every env value that contains
that word. A random 64-character hex string never collides with real text.

## 0. Prerequisites

### Code

Deploy nothing until the agency commit you will deploy has all of these, and
run the migration from a checkout of **that** commit (`git -C agency log -1`):

- `deploy-cloud.nix`: `KIT_HOSTED_ADMINS = "wito-dev:2626131"`. The id is
  from `gh api users/wito-dev --jq .id`. Admins are matched on the id; an
  entry without one admits nobody, so the console has no admin.
- `src/tenants/migrate-hosted.ts` maps a tenant to an account id only when
  the match is unambiguous (below), and removes each legacy tenant **last**,
  after its tokens are revoked and its OpenBao paths deleted, so a failed
  run can be run again.
- The relay keys hosted tenants, the waitlist and invites on the GitHub
  account id, never on the login, which can be renamed and registered again
  by someone else.

Merging the agency MR deploys kit-relay (`deploy`). kit-relay-cloud's
`deploy-cloud` and `wait-cloud` jobs are manual: leave them until the
migration has run.

### OpenBao admin token and policy

OpenBao (`openbao` namespace, in-cluster only) has no root token in use.
Log in as the `admin` role with a token for the `openbao-admin` service
account (nix-configs `kubenix/services/openbao.nix`):

```sh
k -n openbao port-forward svc/openbao 8200:8200 >/dev/null &   # keep it running
export BAO_ADDR=http://127.0.0.1:8200
k -n openbao create token openbao-admin --duration=1h > "$work/sa.jwt"
jq -n --rawfile jwt "$work/sa.jwt" '{role: "admin", jwt: ($jwt | rtrimstr("\n"))}' > "$work/login.json"
curl -sf --data-binary @"$work/login.json" "$BAO_ADDR/v1/auth/kubernetes/login" \
  | jq -r .auth.client_token > "$work/bao"
export BAO_TOKEN="$(cat "$work/bao")"   # an assignment: no process argv holds it
```

The `bao` CLI is `nix shell nixpkgs#openbao`. kit-relay-cloud writes tenant
tokens with check-and-set, so its policy needs `create` and `update` on
`secret/data/tenant/*`:

```sh
bao policy read kit-relay-cloud > "$work/policy.hcl"   # look for secret/data/tenant/*
```

If the file has no `secret/data/tenant/*` stanza with `create` and `update`,
add this one, leave the rest as it is, and write it back. nix-configs already
has it; the running server only has what self-init or an admin wrote.

```sh
cat >> "$work/policy.hcl" <<'EOF'
path "secret/data/tenant/*" { capabilities = ["create", "read", "update"] }
EOF
bao policy write kit-relay-cloud "$work/policy.hcl"
```

### The hosted-tenant migration

The new kit-relay-cloud finds no `gh-<login>` tenant and admits no waitlist
row or invite without an account id, so run the migration before its deploy.
Stop kit-relay-cloud first, so the old relay writes nothing while tenants
move. GitHub deliveries fail while it is down; redeliver the ones you need
from the App's *Advanced* tab afterwards.

```sh
k -n kit-relay-cloud scale deploy relay --replicas=0
```

`deploy-cloud` scales it back: the manifest sets `replicas = 1` and
`kubectl apply` restores a field the config sets. Check `READY 1/1` after
the deploy, and run `k -n kit-relay-cloud scale deploy relay --replicas=1`
if it is not.

**Environment.** The database is kit-relay-cloud's own (db-operator
`Database` `kit-relay-cloud-db` on `postgres-main`); its DSN is
`DATABASE_URL` in the Secret `kit-relay-cloud-db-creds`. Reach it through the
`postgresql` service in namespace `postgresql`:

```sh
k -n postgresql port-forward svc/postgresql 15432:5432 >/dev/null &   # keep it running
k -n kit-relay-cloud get secret kit-relay-cloud-db-creds -o json \
  | jq -r '.data.DATABASE_URL | @base64d' \
  | sed -E 's#@[^@/]+/([^/]*)$#@127.0.0.1:15432/\1#' > "$work/dsn"
```

The App settings and the runtimes are references, not secrets. They are the
values in agency's `deploy-cloud.nix` (`KIT_GITHUB_APP_ID`,
`KIT_GITHUB_APP_SLUG`, `KIT_GITHUB_APP_KEY_REF`,
`KIT_GITHUB_APP_WEBHOOK_SECRET_REF`, `KIT_HOSTED_RUNTIMES`), which the pod
gets through the Secret `kit-relay-cloud-env`. The script resolves them with
the admin `BAO_TOKEN`, which reads `secret/platform/github-app` and the
runtime admin token at `secret/platform/runtime/shared`:

```sh
cat > "$work/migrate.env" <<'EOF'
KIT_GITHUB_APP_ID='bao://platform/github-app#app_id'
KIT_GITHUB_APP_SLUG='bao://platform/github-app#slug'
KIT_GITHUB_APP_KEY_REF='bao://platform/github-app#private_key'
KIT_GITHUB_APP_WEBHOOK_SECRET_REF='bao://platform/github-app#webhook_secret'
KIT_HOSTED_RUNTIMES='[{"name":"shared","label":"SlopKit shared","url":"https://rig-runtime.slopkit.dev","tokenRef":"bao://platform/runtime/shared#token","triggerTokenRef":"bao://platform/runtime/shared#trigger"}]'
EOF
# compare KIT_HOSTED_RUNTIMES with deploy-cloud.nix; then
set -a; . "$work/migrate.env"; set +a
node -e 'JSON.parse(process.env.KIT_HOSTED_RUNTIMES)' && echo runtimes-ok   # throws if a value lost its quotes
export FLUE_DATABASE_URL="$(cat "$work/dsn")"; unset BAO_K8S_ROLE
```

Every value is single-quoted: the file is sourced, and an unquoted value
loses its double quotes (the JSON), and a word after a space or a `#` that
starts a word.

**Run it** from the agency checkout (`npm ci` first), with Node 26
(`nix shell nixpkgs#nodejs_26`):

```sh
node scripts/migrate-hosted-tenants.ts            # dry run: reads only, no DDL, no writes
node scripts/migrate-hosted-tenants.ts --write    # do it
```

The dry run prints one line per move, fix and skip, and exits 1 while there
are skips. Account ids come from the App's installations, never from a login.
A tenant `gh-<login>` maps by itself only when exactly one installation has
that login, the installation was created before the tenant, and the
account's `created_at` is before the tenant's too. Anything else, such as an
account that renamed, or a login another account took and installed with, is
a `skip`. For a skip, read the printed account `created_at`, installation id
and installation `created_at`, check on GitHub that the installation is the
tenant's account, and only then map it:

```sh
node scripts/migrate-hosted-tenants.ts --map gh-<login>=<installation id>          # dry run again
node scripts/migrate-hosted-tenants.ts --map gh-<login>=<installation id> --write
```

`--write` adds only the columns it writes. For each tenant it writes
`gh-<id>`, revokes the never-expiring `hosted/gh-<login>` and
`hosted/gh-<login>/manage` tokens on the runtime, deletes the tenant's
OpenBao paths, and only then removes `gh-<login>`. If it stops halfway (a
revoke fails, the network drops), run it again: it picks up where it
stopped. Waitlist rows get the account id of their installation. **Invites
without an id are not filled in**: a login typed long ago may belong to
someone else now. Uninvite each one the script lists and invite it again in
the console after the deploy, which records the id.

**One sign of a rename turns auto-mapping off.** When a legacy tenant's
login has no installation, or an installation off the waitlist matches no
tenant, the dry run prints `doubt` lines and maps nothing by login: a rename
shows up as both, and an account admitted under its own login that renamed
into another's old login passes every per-tenant check (and console sign-in
rows are gone at logout). Then give every tenant a `--map`, each checked on
GitHub.

**A journaled move.** Each move is journaled in `agency_hosted_migration`
before it writes anything, and a rerun finishes it: a later `--map` that
names another installation is a skip, and so is a `gh-<id>` that exists but
that run did not write. To start such a move over, forget it:

```sh
node scripts/migrate-hosted-tenants.ts --forget gh-<login> --map gh-<login>=<installation id>           # dry run
node scripts/migrate-hosted-tenants.ts --forget gh-<login> --map gh-<login>=<installation id> --write
```

`--forget` runs `delete from agency_hosted_migration where legacy_id =
'gh-<login>'`. What the forgotten run wrote to its `gh-<id>` stays: check
that tenant, and remove it (`node scripts/tenants.ts rm-tenant gh-<id>`) if
it is not the account's.

**The legacy sessions.** The moved tenants' sessions on the runtime are named
`gh-<login>.…`; the migration revoked their tokens, which archived them, and
nothing reaches them any more. Delete them (§ 3 step 4 deletes every hosted
session again):

```sh
curl -sf -H @"$work/admin.h" https://rig-runtime.slopkit.dev/v1/sessions \
  | jq -r '.sessions[] | select((.name // "") | test("^gh-[a-z0-9-]*[a-z-][a-z0-9-]*\\.")) | .id' > "$work/legacy-sessions"
while read -r id; do
  curl -sf -X DELETE -H @"$work/admin.h" "https://rig-runtime.slopkit.dev/v1/sessions/$id"
done < "$work/legacy-sessions"
```

The pattern takes a namespace with a letter or a dash in it (`gh-acme.`),
never an account id (`gh-123.`).

Then run `deploy-cloud` and `wait-cloud` (§ 1).

## 1. Deploy order

Deploy **agency first, then rig straight after.** Rig first makes every new
operator create fail with 400: an old relay still sends env that the new
runtime refuses. Agency first fails safe: for the minutes until rig is
deployed, new tenant tokens come out without scopes, which a runtime refuses.

Then run the `/proc` probe (§ 7) against the new pod. **It must pass after
this step and before § 2**: rotating secrets a session can still read
rotates nothing. Run on the old pod, the probe only shows the bug (uid 0,
the pod's environment readable); that is no reason to rotate early.

## 2. The pod secrets

The runtime pod's env is the Secret `slopkit-rig-env` (`envFrom`, no other
env), plus the data volume `relay-data` at `/data`. The table is the
Secret's keys (`k -n slopkit-rig get secret slopkit-rig-env -o json | jq '.data | keys'`),
then what reached the pod in sessions' stored env. Rotate each at its source,
set the new value where it is read, and revoke the old one.

| Secret | Source | Where it is set |
|---|---|---|
| `RIG_RUNTIME_TOKEN` (administrative) | `$work/admin` | CI variable on slopkit/rig. The runtime reads `RIG_RUNTIME_TOKEN`, else `KIT_RUNTIME_TOKEN`. A rig box reads it from `~/.config/rig/box-admin-token`. |
| `SLACK_SIGNING_SECRET`, `SLACK_BOT_TOKEN` | Slack app → Basic Information → *Regenerate*; OAuth → *Reinstall*. Last, as below | CI variables on slopkit/rig |
| `GITLAB_TOKEN` (CI `GITLAB_GROUP_ACCESS_TOKEN`) | GitLab group → Access tokens: create a new one, revoke the old | CI variable on slopkit/rig; kit-relay's `GITLAB_TOKEN` too |
| `DEEPSEEK_API_KEY`, `OPENROUTER_API_KEY` | Each provider's console: new key, delete the old | CI variables (rig; DeepSeek on agency too) |
| `HUNT_TOKEN` (CI `HUNT_SERVER_TOKEN`) | hunt-server's write token (slopkit/hunt `deploy/hunt-server`) | Group CI variable |
| `FLUE_DATABASE_URL`, `DATABASE_URL` (CI `FLUE_PG_PASSWORD`) | `ALTER ROLE <FLUE_PG_USER> PASSWORD …` on `postgres-main` | Group CI variable; kit-relay's `FLUE_DATABASE_URL` too |
| `GITLAB_WEBHOOK_TOKEN` | `$work/hook` | § 4 |
| `RIG_TRANSCRIPT_TOKENS` | `$work/transcript` (one per reader, comma separated) | Group CI variable; give each reader its new value |
| `KIT_TOKEN_DEVELOPER`, `_PLANNER`, `_REVIEWER`, `_SCAFFOLDER`, `_TESTER` | Each role user's PAT in GitLab: new one, revoke the old | Agency CI variables `KIT_TOKEN_<ROLE>`. `deploy.nix` dropped these keys (d6f1fab9), but `kubectl apply` never pruned them from the Secret: remove them (below) |
| Runner identity key, `runner/tokens.json` | § 3 | The data volume |

Not secrets: `GITLAB_HOST`, `RIG_DATA_DIR`, `RIG_RELEASE_VERSION`,
`RIG_RUNTIME_PLAIN`, `RIG_RUNTIME_PORT`, `RIG_SHUTDOWN_GRACE_MS`,
`RIG_SHUTDOWN_TURN_GRACE_MS`, `RIG_TRANSCRIPT_RETENTION_MS`,
`SECRETSPEC_PROVIDER`. There is no S3 key: `deploy.nix` sets no `AWS_*`, and
its `storage.enable` is the `/data` volume.

```sh
k -n slopkit-rig patch secret slopkit-rig-env --type=json -p '[
  {"op":"remove","path":"/data/KIT_TOKEN_DEVELOPER"},{"op":"remove","path":"/data/KIT_TOKEN_PLANNER"},
  {"op":"remove","path":"/data/KIT_TOKEN_REVIEWER"},{"op":"remove","path":"/data/KIT_TOKEN_SCAFFOLDER"},
  {"op":"remove","path":"/data/KIT_TOKEN_TESTER"}]'
```

**kit-relay's secrets that reached the runtime.** kit-relay (namespace
`kit-relay`, Secret `kit-relay-env`) hands its sessions their env
(`src/runtime/*-env.ts`), and the runtime stored it in `/data`. Rotate, as
agency CI variables:

- `KIT_TOKEN_<ROLE>` for all 11 roles: developer, documenter, guardian,
  indexer, janitor, operator, planner, reviewer, scaffolder, steward,
  tester. Each is a slopkit group CI variable. `kit-relay-env` holds 10:
  `deploy.nix` does not pass `KIT_TOKEN_INDEXER`, which only the CI indexer
  jobs read, but their indexer sessions ran on this runtime with it.
- `BRAVE_API_KEY`, `MOB_API_KEY`, `GAWK_PUSH_TOKEN`, and `MEM_ASK_TOKEN` (§ 3).
- `RIG_TOKEN_<ROLE>` and `RIG_RUNTIME_TOKEN` follow from § 3 and this table.

kit-relay's `KIT_CONSOLE_SECRET`, `KIT_CONSOLE_OAUTH_CLIENT_SECRET` and
`KIT_WEBHOOK_TOKEN` (§ 4) never went into a session env.

**kit-relay-cloud** (namespace `kit-relay-cloud`, Secrets
`kit-relay-cloud-env` and `kit-relay-cloud-db-creds`) holds only `bao://`
references and its database password, neither of which reached the runtime.
What did: the shared runtime's admin and trigger token in OpenBao (below and
§ 4) and the tenant tokens (§ 3).

Where else the administrative token lives:

- CI variable `RIG_RUNTIME_TOKEN` on slopkit/agency: kit-relay's env.
- OpenBao `secret/platform/runtime/shared`, field `token`: kit-relay-cloud.
  Set it with `bao kv patch secret/platform/runtime/shared token=- < "$work/admin"`
  (`patch`, not `put`: `put` drops the `trigger` field).
- `~/.config/rig/runtimes.json` on every machine that saved the runner with
  it: § 5.
- Previews generate their own token (`scripts/ci/generate-runtime-token.sh`):
  nothing to do.

Set every CI variable except Slack's, then run the deploy pipeline on `main`
of rig and agency (kit-relay, then `deploy-cloud`).

**Slack, last.** Slack signs each request with the signing secret, and
*Regenerate* ends the old one at once: every Slack event and command fails
until the pod has the new value. A pipeline takes minutes; patching the
Secret takes one pod restart. So, with nothing in between:

```sh
# 1. Slack app → Basic Information → Regenerate; paste the secret into "$work/slack" with an editor. Then at once:
k -n slopkit-rig get secret slopkit-rig-env -o json \
  | jq --rawfile v "$work/slack" '.data.SLACK_SIGNING_SECRET = ($v | rtrimstr("\n") | @base64)' \
  | k apply -f -
k -n slopkit-rig rollout restart deploy relay && k -n slopkit-rig rollout status deploy relay
# 2. Then set the CI variable SLACK_SIGNING_SECRET on slopkit/rig from "$work/slack", so the next deploy keeps it.
```

Slack retries a failed event a few times over the next minutes, so most of
the gap is redelivered; a slash command in it fails for whoever typed it.
Reinstalling for a new `SLACK_BOT_TOKEN` goes the same way; that token is
only used for outbound posts, so its gap loses no inbound request.

## 3. The runner identity key and the durable tokens

The key at `/data/runner/identity` signs every JWT the runtime issues (role
tokens, root tokens, hosted tenant tokens, control tokens). It also seals each
session's stored create env and token bag, and the bag keys of SSH-bound
tokens. Whoever read it can mint any JWT.

`runner/tokens.json` holds the durable opaque tokens (runner logins, editor
connect links, SSH-bound tokens) as SHA-256 hashes. A hash is no credential,
but a session could **write** the file: a planted entry is a token only its
author knows, and one with `sshKeys` is an SSH login. Revoking only what
looks wrong relies on spotting the plant, so the file goes too, and every
machine logs in again (§ 5).

Rotating both does this:

- **Every JWT stops validating**: `RIG_AGENCY_TOKEN`, every `RIG_TOKEN_<ROLE>`,
  `MEM_ASK_TOKEN`, the hosted tenants' tokens and the operator control
  tokens. Sessions they created lose their tenant: their chain no longer
  resolves.
- **Every durable token stops validating**, with the SSH keys bound to it.
- **Sealed records cannot be opened.** A session starts without its stored
  env and bag, and logs `cannot open its stored env`.

Procedure, in one maintenance window:

1. Stop the runtime, so nothing writes `/data`, and open the volume in a
   helper pod on the runtime's own image:

   ```sh
   k -n slopkit-rig scale deploy relay --replicas=0
   img="$(k -n slopkit-rig get deploy relay -o jsonpath='{.spec.template.spec.containers[0].image}')"
   k -n slopkit-rig run data-fix --restart=Never --image="$img" --overrides='{"spec":{
     "imagePullSecrets":[{"name":"gitlab-registry"}],
     "volumes":[{"name":"d","persistentVolumeClaim":{"claimName":"relay-data"}}],
     "containers":[{"name":"data-fix","image":"'"$img"'","command":["sleep","infinity"],
       "volumeMounts":[{"name":"d","mountPath":"/data"}]}]}}'
   ```

2. Move aside `runner/identity`, `runner/tokens/`, `runner/revoked.json` and
   `runner/tokens.json`, take the copy off the volume for the audit (§ 6),
   then delete it there:

   ```sh
   k -n slopkit-rig exec data-fix -- sh -c 'cd /data && mkdir incident &&
     mv runner/identity runner/tokens runner/revoked.json runner/tokens.json incident/'
   k -n slopkit-rig exec data-fix -- tar -C /data -cz incident > "$HOME/rig-data-incident.tgz"
   k -n slopkit-rig exec data-fix -- rm -rf /data/incident
   k -n slopkit-rig delete pod data-fix
   ```

   Keep the archive offline, and destroy it after § 6.
3. Scale back up (`--replicas=1`). The runtime writes a fresh identity and an
   empty `tokens.json`.
4. Delete the Agency sessions (`agency-*`) and every hosted tenant's
   (`gh-<id>.…`, and any `gh-<login>.…` the migration left). Their stored env
   and bags are sealed to the old key and their token chains are gone: they
   would start empty-handed and unreachable. Keep rig's own operator sessions
   (memory-ask, deepwriter), but check their env against § 2.

   ```sh
   curl -sf -H @"$work/admin.h" https://rig-runtime.slopkit.dev/v1/sessions \
     | jq -r '.sessions[] | select((.name // "") | test("^agency-|^gh-[a-z0-9-]+\\.|\\.agency-")) | .id' > "$work/agency-sessions"
   while read -r id; do
     curl -sf -X DELETE -H @"$work/admin.h" "https://rig-runtime.slopkit.dev/v1/sessions/$id"
   done < "$work/agency-sessions"
   ```

5. Re-mint Agency's tokens with the new administrative token:

   ```sh
   cd agency
   export RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev
   RIG_RUNTIME_TOKEN="$(cat "$work/admin")" node scripts/rig-child-tokens.ts root > "$work/root.env"   # RIG_AGENCY_TOKEN=…
   set -a; . "$work/root.env"; set +a
   # $work/pat/<role>: each role's NEW PAT from § 2, one file per role, written with an editor.
   for role in developer documenter guardian indexer janitor operator planner reviewer scaffolder steward tester; do
     [ -s "$work/pat/$role" ] || { echo "missing $work/pat/$role"; break; }
     export "KIT_TOKEN_$(printf %s "$role" | tr a-z A-Z)=$(cat "$work/pat/$role")"   # export is a builtin: no argv
   done
   node scripts/rig-child-tokens.ts mint > "$work/roles.env"   # RIG_TOKEN_<ROLE>=… for all 11 roles
   ```

   `mint` with no role mints every role and refuses if one PAT is unset
   (`no PAT for indexer` when only `kit-relay-env` was sourced: the
   indexer's PAT is the group CI variable `KIT_TOKEN_INDEXER`). The indexer's
   `RIG_TOKEN_INDEXER` is minted like the others; its bag gets that PAT.

   Put each line of `$work/root.env` and `$work/roles.env` in the agency CI
   variable of the same name (masked, protected), then redeploy kit-relay.
   Mint `MEM_ASK_TOKEN` again the way it was made (`rig token mint`) and set
   it on slopkit/agency.
6. Hosted tenants: delete every `secret/tenant/<id>/runtime/<runtime>/{session,manage}`
   path in OpenBao, as admin. kit-relay-cloud mints new ones at the next
   delivery. List, then delete (an own runtime's `token` path stays):

   ```sh
   bao kv list -format=json secret/tenant/ | jq -r '.[]' | while read -r tenant; do      # gh-123/
     bao kv list -format=json "secret/tenant/${tenant}runtime/" 2>/dev/null | jq -r '.[]' | while read -r rt; do   # slopkit-shared/
       for leaf in session manage; do
         echo "secret/tenant/${tenant}runtime/${rt}${leaf}"
       done
     done
   done > "$work/tenant-paths"
   cat "$work/tenant-paths"                                          # check the list
   while read -r path; do bao kv metadata delete "$path"; done < "$work/tenant-paths"
   ```

   A path that is not there answers fine; `metadata delete` removes every
   version.
7. Operator control tokens need nothing: kit-relay mints one at each wake and
   each subscription prompt that finds less than 12 hours left.

**Token record buckets.** The runtime caps records at 5,000 per bucket: a
root's descendants, or the top-level tokens of one label family (the label
up to its last `/`). Every hosted tenant's session token is top-level and
labelled `hosted/gh-<id>`, so all of them share the one `hosted` bucket
(manage tokens are `hosted/gh-<id>/manage`, a family per tenant). A renewal
revokes the old token, which stays a record until it expires, up to 30 days
later and an hour more, so a tenant holds about two. That fits about 2,500
tenants; split the bucket before 2,000 (label each tenant's session token
`hosted/gh-<id>/session`, its own family, or mint them under a per-tenant
root). The count: `curl -sf -H @"$work/admin.h" https://rig-runtime.slopkit.dev/v1/tokens | jq '[.tokens[] | select(.label | test("^hosted/gh-[0-9]+$"))] | length'`.

## 4. The webhook secret and the GitLab hooks

`KIT_WEBHOOK_TOKEN` and `GITLAB_WEBHOOK_TOKEN` are one value: GitLab sends it
to kit-relay, and kit-relay sends it to the runtime's triggers. Change it
everywhere at once.

1. The CI variables `KIT_WEBHOOK_TOKEN` (agency group) and `GITLAB_WEBHOOK_TOKEN`
   (slopkit/rig): the content of `$work/hook`.
2. `bao kv patch secret/platform/runtime/shared trigger=- < "$work/hook"`.
3. Every GitLab hook that points at kit-relay, on the group and on each
   project. GitLab's PUT replaces the hook, so send its `url` with the token:

   ```sh
   # $work/auth: one line, `PRIVATE-TOKEN: <a group Owner's token>`, written with an editor
   curl -sf -H @"$work/auth" https://gitlab.techtailors.net/api/v4/groups/slopkit/hooks | jq '.[] | {id, url}'
   curl -sf -X PUT -H @"$work/auth" \
     --data-urlencode "url=https://<kit-relay host>/hooks/gitlab" --data-urlencode "token@$work/hook" \
     https://gitlab.techtailors.net/api/v4/groups/slopkit/hooks/<hook id>
   # per project: …/api/v4/projects/<id>/hooks and …/projects/<id>/hooks/<hook id>
   ```

4. Redeploy rig, kit-relay and kit-relay-cloud. Re-send a delivery that failed
   in between from the hook's *Recent events*.

## 5. Machines, and no old token left

§ 3 removed every durable token, so every runner login and editor connect
link is dead. On each machine that uses the runtime:

```sh
rig runner rm <name> --keep-token
rig runner add <name> rig-runtime.slopkit.dev   # approve the login
```

Make new connect links for editors that used one. Then list the tokens with
the new administrative token: everything on the list must be something you
minted or approved since § 3. Revoke anything else. The legacy
`hosted/gh-<login>` tokens were revoked by the migration (§ 0) and died with
the identity key anyway; none may show.

```sh
export RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev
RIG_RUNTIME_TOKEN="$(cat "$work/admin")" rig token list
RIG_RUNTIME_TOKEN="$(cat "$work/admin")" rig token revoke <id>
```

## 6. Audit `/data` and the node

Anything a session could write in `/data` may have been planted. On the
volume, and in the archive from § 3, look for:

- `runner/tokens/*.json` and `runner/tokens.json`: records no mint explains
  (label, `createdAt`, parent), and any `sshKeys`.
- `authorized_keys` files anywhere under `/data`.
- Trigger files and cron-like schedules: `trigger-providers.json`, the
  agents' trigger declarations, anything that starts sessions unasked.
- Image and agent records that point at an image nobody published, and store
  paths in `/data` that no session needs (`POST /v1/gc` lists what it keeps).
- Files whose owner is not the runtime's uid, or that changed while the
  runtime was down.

On the node: the pod was privileged, so check what a root process in it
could reach. Look at the host's `authorized_keys`, systemd units and timers,
cron, `/etc/rancher`, the kubelet's certificates, and running processes
outside the cluster's. Rotate the node's k3s token and kubeconfig if in
doubt.

## 7. Check, and the `/proc` probe

```sh
curl -s -o /dev/null -w '%{http_code}\n' -H @"$work/admin.h" https://rig-runtime.slopkit.dev/v1/sessions   # 200
# the old token, from a header file you write by hand: 401
```

The probe makes a session as a non-administrative token, the way every
tenant does, and looks at what it can reach. Run it after § 1 (it gates
§ 2: do not rotate until it passes), and again at the end. Until § 2 is
done, write `$work/admin.h` by hand with the current administrative token.

```sh
export RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev
printf '{"label":"probe","scopes":["session:create","acp"],"ttlMs":3600000,"copyBag":false}' > "$work/mint.json"
curl -sf -H @"$work/admin.h" -H 'content-type: application/json' --data-binary @"$work/mint.json" \
  "$RIG_RUNTIME_URL/v1/tokens" > "$work/probe.json"
jq -r .id "$work/probe.json" > "$work/probe.id"        # to revoke it afterwards
jq -r .token "$work/probe.json" > "$work/probe"
printf 'Authorization: Bearer %s\n' "$(cat "$work/probe")" > "$work/probe.h"
printf '{"name":"proc-probe","agent":"repo.slopkit.dev/agency-reviewer","backend":"nix"}' > "$work/create.json"
curl -sf -H @"$work/probe.h" -H 'content-type: application/json' --data-binary @"$work/create.json" \
  "$RIG_RUNTIME_URL/v1/sessions" | jq -r .id > "$work/probe.session"
cat > "$work/probe.sh" <<'EOF'
echo "uid $(id -u)"
grep CapEff /proc/self/status
echo "pids $(ls /proc | grep -c '^[0-9]')"
echo "environs-with-pod-secrets $(grep -la -e SLACK_SIGNING_SECRET -e GITLAB_TOKEN -e RIG_RUNTIME_TOKEN /proc/[0-9]*/environ 2>/dev/null | wc -l)"
for f in $(grep -la -e SLACK_SIGNING_SECRET -e GITLAB_TOKEN -e RIG_RUNTIME_TOKEN /proc/[0-9]*/environ 2>/dev/null); do
  echo "  hit $f uid $(stat -c %u "$f") $(tr '\0' ' ' < "${f%environ}cmdline" | cut -c1-60)"
done
ls /data > /dev/null 2>&1 && echo DATA-READABLE || echo data-refused
for target in 169.254.169.254:80 192.168.8.100:443 51.255.95.233:10250 51.255.95.233:6443; do
  timeout 3 bash -c "exec 3<>/dev/tcp/${target%:*}/${target#*:}" 2>/dev/null && echo "OPEN $target" || echo "blocked $target"
done
EOF
RIG_RUNTIME_TOKEN="$(cat "$work/probe")" rig shell proc-probe --script "$(cat "$work/probe.sh")"
```

Do not check `/proc/1/environ`: inside the session's PID namespace, pid 1 is
the session's own init, so reading it proves nothing. The `grep` looks for
the names of the pod's secrets in the environment of every process the
session can see.

The probe passes when:

- `uid` is not 0: it is in the session uid range (`RIG_SESSION_UID_BASE`).
- `CapEff` is `0000000000000000`.
- `pids` is small: the session's own processes, not the pod's.
- `environs-with-pod-secrets` is `0`. A `hit` line names the process: if
  its uid is the session's and its command is the agent's own (a layer that
  sets an empty `GITLAB_TOKEN`), make the probe session with an agent that
  sets none of the three names and run it again. A hit owned by uid 0 or the
  runtime's uid is the bug.
- It prints `data-refused`.
- Every target is `blocked`: the metadata address, omega's ingress
  (192.168.8.100), and the node's (51.255.95.233) kubelet and API server.

Delete the probe session and revoke the probe token, then clean up:

```sh
curl -sf -X DELETE -H @"$work/admin.h" "$RIG_RUNTIME_URL/v1/sessions/$(cat "$work/probe.session")"
curl -sf -X DELETE -H @"$work/admin.h" "$RIG_RUNTIME_URL/v1/tokens/$(cat "$work/probe.id")"
rm -rf "$work"
```

Then mention an Agency role on an MR: it must wake.
