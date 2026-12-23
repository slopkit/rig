# Rotating the runtime's administrative token

Do this when the administrative token (`RIG_RUNTIME_TOKEN`) of
`rig-runtime.slopkit.dev` may have been read by someone who should not hold
it, for example because a session's env held it. Until 2026-12, Agency's
operator sessions did. Rotate the webhook secrets in the same window: those
sessions held `GITLAB_WEBHOOK_TOKEN` too.

Rotating the administrative token does **not** end the JWT runtime tokens.
They are signed by the runner's identity key, not by the administrative token,
so they stay valid after it changes. Anyone who held the old administrative
token could also mint tokens of their own. Step 4 revokes them.

Never put a token on a command line. Each command below reads its value from
a file in a private temporary directory, which you delete at the end.

```sh
umask 077; work="$(mktemp -d)"
od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$work/admin"    # the new administrative token
od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$work/hook"     # the new webhook secret
```

## 1. Where the administrative token lives

| Place | What reads it | How to change it |
|---|---|---|
| CI variable `RIG_RUNTIME_TOKEN` on slopkit/rig (protected, masked) | `deploy.nix` puts it in the pod env, through the Kubernetes Secret Push renders (`slopkit-rig-env` in namespace `slopkit-rig`) | Settings → CI/CD → Variables: paste the content of `$work/admin`. Then run the deploy pipeline on `main` (a web pipeline). Push rewrites the Secret and restarts the pod. |
| Previews (`deploy_review`) | Each preview deploy generates its own token (`scripts/ci/generate-runtime-token.sh`), stored in the `preview-runtime-token` artifact | Nothing to change. A preview never holds the production token. |
| CI variable `RIG_RUNTIME_TOKEN` of slopkit/agency (group or project variable) | kit-relay's env (`deploy.nix`); `kit:assert-secrets` checks that it is set | Set it to the content of `$work/admin`, then redeploy kit-relay. `kit:assert-secrets` fails if the variable is empty, which is what you want. |
| OpenBao `secret/platform/runtime/shared`, field `token` | kit-relay-cloud (`deploy-cloud.nix`, `bao://platform/runtime/shared#token`) mints hosted tenants' tokens with it | `bao kv patch secret/platform/runtime/shared token=- < "$work/admin"`, as the OpenBao `admin` role. Use `patch`, not `put`: `put` would drop the `trigger` field. Then restart kit-relay-cloud. |
| `~/.config/rig/runtimes.json` on every machine that saved this runner with the administrative token (`rig runner add … --token`) | `rig` on that machine | `rig runner rm <name> --keep-token`, then `rig runner add <name> rig-runtime.slopkit.dev` and approve the login. That saves a login token, not the administrative one. |
| A rig box (`nix/rig-box`): `~/.config/rig/box-admin-token` | That box's own runtime | A different runtime with its own token, so it needs a rotation only if it leaked too: delete the file and run `systemctl restart rig-box-runtime`. `prepareRuntime` generates a new one, and `rig-box-t3-token` re-mints T3's token. |
| Operator sessions created before the fix | Their stored create env | Since this release the runtime withholds a runtime secret from a session's stored env and bag at every start and resume, and logs `stored env <KEY> withheld`. Delete these sessions anyway (step 5): they held the old token. |

## 2. The webhook secrets

`KIT_WEBHOOK_TOKEN` and `GITLAB_WEBHOOK_TOKEN` hold the same value. GitLab
sends it to kit-relay, and kit-relay sends it to the runtime's triggers. Change
it everywhere at once, or deliveries fail in between.

1. CI variable `KIT_WEBHOOK_TOKEN` (agency group) and, on slopkit/rig,
   `GITLAB_WEBHOOK_TOKEN` (or `KIT_WEBHOOK_TOKEN` if that is the one set):
   the content of `$work/hook`.
2. OpenBao: `bao kv patch secret/platform/runtime/shared trigger=- < "$work/hook"`.
3. Every GitLab hook that points at kit-relay (`/hooks/gitlab`), on the group
   and on each project:

   ```sh
   # $work/auth holds one line, `PRIVATE-TOKEN: <a group Owner's token>`, written with an editor
   curl -sf -H @"$work/auth" "https://gitlab.techtailors.net/api/v4/groups/slopkit/hooks" | jq '.[] | {id, url}'
   curl -sf -X PUT -H @"$work/auth" --data-urlencode "token@$work/hook" \
     "https://gitlab.techtailors.net/api/v4/groups/slopkit/hooks/<hook id>"
   # per project: …/api/v4/projects/<id>/hooks and …/projects/<id>/hooks/<hook id>
   ```

4. Redeploy rig, kit-relay and kit-relay-cloud. A delivery that failed during
   the switch can be re-sent from the hook's *Recent events* in GitLab.

## 3. Check

```sh
curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $(cat "$work/admin")" https://rig-runtime.slopkit.dev/v1/sessions   # 200
curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer <old token, from a file>" https://rig-runtime.slopkit.dev/v1/sessions   # 401
```

Then mention an Agency role on an MR: the role must wake.

## 4. Revoke the tokens that outlive the rotation

List every token and read the labels. `rig token list` takes the new
administrative token from a saved runner, or from `RIG_RUNTIME_URL` and
`RIG_RUNTIME_TOKEN`:

```sh
RIG_RUNTIME_URL=https://rig-runtime.slopkit.dev RIG_RUNTIME_TOKEN="$(cat "$work/admin")" rig token list
```

Revoke with `rig token revoke <id>` (same env):

- **Operator control tokens**, label `agency/operator-control` (before this
  release: one token per 30 days, valid for 90 days) and
  `agency/operator-control/<session>` (after it: one per session, valid for
  24 hours). Operator sessions held them. They create no sessions, so revoking
  them retires nothing. kit-relay mints a new one at the next wake.
- **Hosted tenants' managing tokens**, label `hosted/<tenant>/manage`. A hosted
  operator session held its tenant's token. Revoke them, then delete each
  `secret/tenant/<tenant>/runtime/shared/manage` in OpenBao, so kit-relay-cloud
  mints a fresh one. Do not revoke `hosted/<tenant>` session tokens: no
  session held them, and revoking one archives that tenant's sessions.
- **Any token you cannot account for**, especially one created while the old
  administrative token was exposed: whoever held that token could mint tokens
  that are still valid now. Revoking a token stops and archives the sessions
  it and its descendants created (`rig token revoke` lists them).

Agency's `agency` root token and its `agency/<role>` children lived only in
kit-relay's env and CI variables, never in a session. Rotate them
(`scripts/rig-child-tokens.ts` in agency) only if one of those leaked too.

## 5. Delete the old operator sessions

The sessions the administrative token created have no `tokenJti`,
`creatorToken` or `triggerKey`:

```sh
curl -sf -H "Authorization: Bearer $(cat "$work/admin")" https://rig-runtime.slopkit.dev/v1/sessions \
  | jq -r '.sessions[] | select(.tokenJti == null and .creatorToken == null and .triggerKey == null) | [.id, .name, .status] | @tsv'
```

Delete the Agency ones (`agency-operator-*`) with
`DELETE /v1/sessions/<id>`. The next mention starts that conversation cold.
Keep rig's own operator sessions (memory-ask, deepwriter): they never held the
token.

```sh
rm -rf "$work"
```
