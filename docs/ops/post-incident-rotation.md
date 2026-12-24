# Post-incident rotation: rig-runtime.slopkit.dev

Until the session-privilege fix (2026-12), a session on the shared runtime ran
as uid 0 in the privileged runtime pod. Any session could read
`/proc/1/environ` (every secret the pod holds) and `/data` (the runner
identity key, every token record, every session's stored env). Assume all of
it was read. This runbook rotates **every** pod secret, not only the
administrative token, and it runs in a fixed order:

0. Prerequisites (OpenBao policy, hosted-tenant migration, the `/proc` probe).
1. Deploy: agency first, then rig straight after.
2. Rotate the pod secrets.
3. Rotate the runner identity key, then re-mint every JWT.
4. The webhook secret and the GitLab hooks.
5. Revoke the durable opaque tokens and the legacy hosted tokens.
6. Audit `/data` and the node.
7. Check.

Never put a secret on a command line, where `ps` and the shell history see it.
Each value lives in a file in a private temporary directory; `curl` reads
headers with `-H @file` and bodies with `--data-binary @file`, never
`$(cat …)`. Delete the directory at the end.

```sh
umask 077; work="$(mktemp -d)"
rand() { od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$work/$1"; }   # 32 random bytes, hex
rand admin; rand hook; rand transcript
printf 'Authorization: Bearer %s\n' "$(cat "$work/admin")" > "$work/admin.h"   # printf is a builtin: no process sees it
```

Every new secret is 32 random bytes. That is not only hygiene: the runtime
refuses any session env value that **contains** a runtime secret of 8 bytes or
more (`carries_secret`), as a substring and base64- or percent-encoded. A weak
secret such as `gitlab-webhook` would refuse every env value that contains
that word. A random 64-character hex string never collides with real text.

## 0. Prerequisites

**OpenBao policy.** kit-relay-cloud writes tenant tokens with check-and-set,
so its policy needs `create` and `update` on `secret/data/tenant/*`:

```sh
bao policy read kit-relay-cloud > "$work/policy.hcl"   # look for secret/data/tenant/*
```

If the file has no `secret/data/tenant/*` stanza with `create` and `update`,
add this one and leave the rest of the file as it is, then write it back:

```sh
cat >> "$work/policy.hcl" <<'EOF'
path "secret/data/tenant/*" { capabilities = ["create", "read", "update"] }
EOF
bao policy write kit-relay-cloud "$work/policy.hcl"
```

The migration below deletes paths, so it runs as the OpenBao `admin` role,
not as kit-relay-cloud.

**Hosted tenants by account id.** The new relay keys hosted tenants on the
GitHub account id (`gh-<id>`), never on the login, which can be renamed and
registered again by someone else. It finds no `gh-<login>` tenant, and admits
no waitlist row or invite without an id. Run the migration from agency against
kit-relay-cloud's database, as the OpenBao `admin` role, before the deploy:

```sh
cd agency
node scripts/migrate-hosted-tenants.ts            # dry run: one line per move, fix and skip
node scripts/migrate-hosted-tenants.ts --map gh-<login>=<installation id>   # only for a skipped tenant you checked by hand
node scripts/migrate-hosted-tenants.ts --write    # do it
```

It reads each account id from the App's installations, never from the login.
It moves each tenant whole, revokes its never-expiring `hosted/gh-<login>` and
`hosted/gh-<login>/manage` tokens, and deletes its OpenBao paths. Read every
`skip` line. An invite without an id admits nobody: invite that account again
in the console, which records its id. Also set `KIT_HOSTED_ADMINS` in
`deploy-cloud.nix` to `<login>:<numeric user id>` (`gh api users/<login> --jq .id`):
an entry without an id admits nobody.

**The `/proc` probe on production.** Run it before rotating anything (§ 7
has the commands). Rotating secrets that a session can still read rotates
nothing.

## 1. Deploy order

Deploy **agency first, then rig straight after.** Rig first makes every new
operator create fail with 400: an old relay still sends env that the new
runtime refuses. Agency first fails safe: for the minutes until rig is
deployed, new tenant tokens come out without scopes, which a runtime refuses.
After both are deployed, run the probe again.

## 2. The pod secrets

Every value the pod held is in this table. Rotate each one at its source, set
the new value where the pod reads it, and revoke the old one.

| Secret | Source | Where the pod reads it |
|---|---|---|
| `RIG_RUNTIME_TOKEN` (administrative) | `$work/admin` | CI variable on slopkit/rig. The runtime reads `RIG_RUNTIME_TOKEN`, else `KIT_RUNTIME_TOKEN`. The secret checks know it from the token store (`install_admin_secret`), whatever it came from. A rig box reads it from `~/.config/rig/box-admin-token`. |
| `SLACK_SIGNING_SECRET`, `SLACK_BOT_TOKEN` | Slack app → Basic Information → *Regenerate*; OAuth → *Reinstall* | CI variables on slopkit/rig |
| `GITLAB_TOKEN` (the group access token `GITLAB_GROUP_ACCESS_TOKEN`) | GitLab group → Access tokens: create a new one, revoke the old | CI variable |
| `DEEPSEEK_API_KEY`, `OPENROUTER_API_KEY` | Each provider's console: new key, delete the old | CI variables |
| `HUNT_TOKEN` (`HUNT_SERVER_TOKEN`) | hunt-server's write token (slopkit/hunt `deploy/hunt-server`) | Group CI variable |
| `FLUE_PG_PASSWORD` (`FLUE_DATABASE_URL`, `DATABASE_URL`) | `ALTER ROLE <FLUE_PG_USER> PASSWORD …` on the shared Postgres | Group CI variable |
| S3 keys (`AWS_*` from `storage.enable`) | Push mints a Garage key at deploy; delete the old key in Garage | Rendered by Push |
| `GITLAB_WEBHOOK_TOKEN` / `KIT_WEBHOOK_TOKEN` | `$work/hook` | § 4 |
| `RIG_TRANSCRIPT_TOKENS` | `$work/transcript` (one per reader, comma separated) | Group CI variable; give each reader its new value |
| Runner identity key (`/data/runner/identity`) | § 3 | The data volume |

Where else the administrative token lives:

- CI variable `RIG_RUNTIME_TOKEN` on slopkit/agency: kit-relay's env.
- OpenBao `secret/platform/runtime/shared`, field `token`: kit-relay-cloud.
  Set it with `bao kv patch secret/platform/runtime/shared token=- < "$work/admin"`
  (`patch`, not `put`: `put` drops the `trigger` field).
- `~/.config/rig/runtimes.json` on every machine that saved the runner with
  it. There, run `rig runner rm <name> --keep-token`, then
  `rig runner add <name> rig-runtime.slopkit.dev` and approve the login.
- Previews generate their own token (`scripts/ci/generate-runtime-token.sh`):
  nothing to do.

Set every CI variable, then run the deploy pipeline on `main` of rig, agency
(kit-relay) and kit-relay-cloud.

## 3. The runner identity key

The key at `/data/runner/identity` signs every JWT the runtime issues (role
tokens, root tokens, hosted tenant tokens, control tokens). It also seals each
session's stored create env and token bag, and the bag keys of SSH-bound
tokens. Whoever read it can mint any JWT. Rotating it does this:

- **Every JWT stops validating**: `RIG_AGENCY_TOKEN`, every `RIG_TOKEN_<ROLE>`,
  `MEM_ASK_TOKEN`, the hosted tenants' tokens and the operator control
  tokens. Sessions they created lose their tenant: their chain no longer
  resolves.
- **Sealed records cannot be opened.** A session starts without its stored env
  and bag, and logs `cannot open its stored env`. Token records in
  `runner/tokens/` are dead weight.

Procedure, in one maintenance window:

1. Scale the runtime to 0, so nothing writes `/data`.
2. On the volume, move aside `runner/identity`, `runner/tokens/`,
   `runner/revoked.json` and `runner/tokens.json`. Keep the copy offline for
   the audit (§ 6), then destroy it.
3. Delete the Agency sessions (`agency-*`, `*.agency-*`). Their stored env
   and bags are sealed to the old key and their tenants are gone: they would
   start empty-handed and unreachable. Keep rig's own operator sessions
   (memory-ask, deepwriter), but check their env against § 2.
4. Scale back up. The runtime writes a fresh identity.
5. Re-mint Agency's tokens with the new administrative token:

   ```sh
   cd agency
   export RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev
   RIG_RUNTIME_TOKEN="$(cat "$work/admin")" node scripts/rig-child-tokens.ts root > "$work/root.env"   # RIG_AGENCY_TOKEN=…
   set -a; . "$work/root.env"; set +a
   node scripts/rig-child-tokens.ts mint > "$work/roles.env"   # RIG_TOKEN_<ROLE>=… per role; needs KIT_TOKEN_<ROLE>
   ```

   Put each line of `$work/root.env` and `$work/roles.env` in the agency CI
   variable of the same name (masked, protected), then redeploy kit-relay.
   Mint `MEM_ASK_TOKEN` again the way it was made (`rig token mint`) and set
   it on slopkit/agency.
6. Hosted tenants: delete every `secret/tenant/<id>/runtime/<runtime>/{session,manage}`
   path in OpenBao. kit-relay-cloud mints new ones at the next delivery.
7. Operator control tokens need nothing: kit-relay mints one at each wake and
   each subscription prompt.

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

## 5. Durable tokens and legacy hosted tokens

Opaque durable tokens do not depend on the identity key, so § 3 leaves them
valid. They are hashed in `runner/tokens.json`. List them with the new
administrative token and revoke every one you cannot account for: runner
logins (`rig runner add` approvals) and redeemed connect links.

```sh
export RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev
RIG_RUNTIME_TOKEN="$(cat "$work/admin")" rig token list
RIG_RUNTIME_TOKEN="$(cat "$work/admin")" rig token revoke <id>
```

Have each machine log in again (`rig runner add`). If the migration in § 0 ran,
the legacy `hosted/gh-<login>` tokens are revoked already. Check that
`rig token list` shows none, and revoke any it does show.

## 6. Audit `/data` and the node

Anything a session could write in `/data` may have been planted. On the
volume (or on the copy from § 3), look for:

- `runner/tokens/*.json` and `runner/tokens.json`: records no mint explains
  (label, `createdAt`, parent), and any `sshKeys`.
- SSH keys bound to tokens (`sshKeys` in records), and `authorized_keys`
  files anywhere under `/data`.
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
# the old token, from a file you write by hand: 401
```

The probe makes a session as a non-administrative token, the way every
tenant does, and looks at what it can reach:

```sh
export RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev
printf '{"label":"probe","scopes":["session:create","acp"],"ttlMs":3600000,"copyBag":false}' > "$work/mint.json"
curl -sf -H @"$work/admin.h" -H 'content-type: application/json' --data-binary @"$work/mint.json" \
  "$RIG_RUNTIME_URL/v1/tokens" | jq -r .token > "$work/probe"
printf 'Authorization: Bearer %s\n' "$(cat "$work/probe")" > "$work/probe.h"
printf '{"name":"proc-probe","agent":"repo.slopkit.dev/agency-reviewer","backend":"nix"}' > "$work/create.json"
curl -sf -H @"$work/probe.h" -H 'content-type: application/json' --data-binary @"$work/create.json" "$RIG_RUNTIME_URL/v1/sessions"
cat > "$work/probe.sh" <<'EOF'
id -u
grep CapEff /proc/self/status
ls /proc | grep -c '^[0-9]'
cat /proc/1/environ > /dev/null 2>&1 && echo ENVIRON-READABLE || echo environ-refused
ls /data > /dev/null 2>&1 && echo DATA-READABLE || echo data-refused
for target in 169.254.169.254:80 192.168.8.100:443 51.255.95.233:10250 51.255.95.233:6443; do
  timeout 3 bash -c "exec 3<>/dev/tcp/${target%:*}/${target#*:}" 2>/dev/null && echo "OPEN $target" || echo "blocked $target"
done
EOF
RIG_RUNTIME_TOKEN="$(cat "$work/probe")" rig shell proc-probe --script "$(cat "$work/probe.sh")"
```

The probe passes when:

- `id -u` is not 0: it is in the session uid range (`RIG_SESSION_UID_BASE`).
- `CapEff` is `0000000000000000`.
- The pid count is small: the session's own processes, not the pod's.
- It prints `environ-refused` and `data-refused`.
- Every target is `blocked`: the metadata address, omega's ingress, and the
  node's kubelet and API server.

Delete the probe session and revoke the probe token, then clean up:

```sh
curl -sf -X DELETE -H @"$work/admin.h" "$RIG_RUNTIME_URL/v1/sessions/proc-probe"
RIG_RUNTIME_TOKEN="$(cat "$work/admin")" rig token revoke <probe id>
rm -rf "$work"
```

Then mention an Agency role on an MR: it must wake.
