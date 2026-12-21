# Design: JWT runtime tokens, secret bags, file secrets

**Status:** Implemented, except the Firecracker backend's env and Agency's move to child tokens (see "What's left")
**Date:** 2026-12-19
**Track:** M6 (independent; M2 uses file secrets when available)
**Related:** [ADR: JWT tokens and secret bags](../../adr/2026-12-19-jwt-tokens-secret-bags-adr.md), [Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md), [run, export, overlays](./2026-11-29-run-export-overlays-design.md)

## Today

- Durable tokens: `runner/tokens.json`, keyed by SHA-256 of the secret,
  `DurableEntry { sessionId?, scopes, expiresAt, label, createdAt, sshKeys }`
  (`rig-runtime-core/src/tokens.rs:458-470`).
- Create-time env sealed with age to the runner's SSH identity
  (`rig-core/src/runner/identity.rs:150-195`).
- Secretspec values from the workspace `.env`, then the runner's process env
  (`rig-core/src/session/secrets.rs:111-133`).
- Precedence: layer secrets < create `env` < context env < fixed values
  (`harness_runner.rs:139-151`).

## Token format

~~Nested JWT: JWS (EdDSA, runner ed25519 identity) inside JWE (`ECDH-ES+A256KW`
with the runner's X25519 key, `A256GCM`). The JWE header carries `kid` (runner
DID) so a client can tell which runner a token belongs to.~~

As built (the "To verify" fallback): a JWS (EdDSA, runner ed25519 identity)
sealed with age to the runner's key, the same seal `env_sealed` uses:

```text
rigjwt1.<kid>.<base64url(age(<64-byte EdDSA signature> || <claims JSON>))>
```

`kid` is the first 8 hex characters of SHA-256 of the runner DID. The JWS
travels decoded inside the seal: the protected header is fixed
(`{"alg":"EdDSA","typ":"JWT"}`), the signature covers the standard compact
signing input, and `jwt::compact_jws` rebuilds the compact form. Base64 inside
base64 would cost a third of the length. `bagIdentity` is the 32 raw bytes of
the age X25519 secret, base64url, not age's bech32 text.

Claims:

| Claim | Meaning |
|---|---|
| `sub` | label or principal |
| `jti` | token id; key of the bag and the denylist |
| `iat`, `exp` | issue and expiry; `exp` absent means no expiry, as today |
| `scopes` | as today, plus `secrets:write`, `tokens:mint` |
| `sid` | session binding (session tokens) |
| `parent` | `jti` of the minting token |
| `agents` | allow-list of agent names; absent means all |
| `bagIdentity` | age X25519 identity (private key) of the token's bag |

Validation: decrypt, verify signature, check `exp`, check `jti` and every
ancestor against the denylist. Opaque tokens keep their current path; the
validator tries JWT when the string starts with `rigjwt1.` (as built; a JWE
would have had five dot-separated parts). The token's record must exist and
its `hash` must match, so a wiped `runner/tokens/` revokes every JWT.

## Storage

`runner/tokens/<jti>.json`: `{ hash, parent, label, createdAt, bagRecipient,
secrets: { <name>: <age ciphertext to bagRecipient> } }` (as built, also
`expiresAt`, `scopes`, `sessionId`, `agents`, `sshKeys`: the metadata listing
shows, and what an SSH key bound to the token logs in with). Names are the keys,
so they are public; values are separate ciphertexts, so a write touches one
entry and needs no other value.
`runner/revoked.json`: denylist of `jti`. SSH key bindings move to the same
record for JWT tokens.

## API

- `POST /v1/tokens` — mint. Admin, or `tokens:mint` for a child. Body: scopes,
  agents, exp, label, `copyBag` (default true for children). Returns the token
  once.
- `GET /v1/tokens`, `GET /v1/tokens/{jti}` — metadata and secret names.
- `PUT /v1/tokens/{jti}/secrets/{name}`, `DELETE …/{name}` — admin, or
  `secrets:write` on self or a descendant. The runtime encrypts the value to the
  target's `bagRecipient`; no token of the target is needed to write.
- Minting a child with `copyBag` decrypts the caller's bag with the caller's
  `bagIdentity` and re-encrypts each value to the child's new recipient.
- `DELETE /v1/tokens/{jti}` — revoke with descendants.
- (As built, for rig boxes) `POST /v1/tokens` with `replaces: <old token>`,
  administrator only: the runtime opens the old token (signature and record,
  ignoring expiry and revocation), copies its bag and (when it is live) its
  SSH keys into the new one, revokes it, and moves every session whose
  `token_jti` is the old `jti` to the new one without retiring them; the
  old token's descendants are revoked and their sessions retired. It answers
  `replaced: { id, sessions, retired }`. A token it cannot open
  replaces nothing. This is how a box re-mints T3's token without stranding
  T3's threads (rig box spec, "T3's scoped token").

CLI: `rig token mint|list|show|revoke`, `rig token secrets set|unset`.

## Sessions

At create: resolve runner-level secrets, then the caller's bag, then create
`env`; seal the merged result to the runner key with the session, replacing
`env_sealed` for new sessions. (As built, the bag is sealed on its own,
`bagSealed`, next to `envSealed`, and merged when an env is built: an export
carries `env` and must never carry a bag, and a reseal replaces the bag alone.
Runner-level secrets are resolved at process start, as before, not stored.) On any request carrying the token for that
session (`session/load`, prompt, resume), re-resolve and reseal. A value that
disappeared is removed and logged by name.

## File secrets

Layer syntax:

```nix
secrets.CODEX_AUTH = { file = ".codex/auth.json"; mode = "0600"; };
```

Materialized into the secretspec manifest as metadata. (As built: the
secret stays in the manifest, and materialize writes the file metadata to
`secretFiles.json` next to it; secretspec has no field for it.) At start and resume the
runtime writes the winning value to `$HOME/<file>` with the mode, and does not
export it as an env var. The file stays writable so tools can refresh it; a
refreshed file is not written back to the bag.

## Agency

Agency mints one child token per client or role with `agents` restricted and
the role's `KIT_TOKEN_<ROLE>` in the bag, then creates sessions with that child
instead of the admin token and per-request `env`.

### What Agency calls (ready for its repository)

Everything below exists on the runtime today; the change is Agency's alone.
`R` is the runner URL, `ADMIN` the administrative token Agency holds now.

1. **Once per runner, by an operator:** mint Agency's own root token and give
   it to Agency in place of `ADMIN`:

   ```sh
   rig token mint --runtime R --label agency \
     --scope session:create --scope acp --scope tokens:mint --scope secrets:write \
     --agent <every agent Agency runs> --json
   ```

   (`POST R/v1/tokens` with `Authorization: Bearer ADMIN` and
   `{ "label": "agency", "scopes": [...], "agents": [...] }`; the answer's
   `token` is shown once, `id` is its `jti`.) Agency keeps the token as a
   secret, e.g. `RIG_AGENCY_TOKEN`.
2. **Once per client or role, by Agency** with its root token
   (`Authorization: Bearer $RIG_AGENCY_TOKEN`):
   - `POST R/v1/tokens` `{ "label": "<client>/<role>", "scopes":
     ["session:create", "acp"], "agents": ["<role's agents>"], "copyBag":
     false }` → `{ "token", "id" }`. Store `token` per role; `id` names it.
     A child can never hold more than the root: scopes, agents, expiry.
   - `PUT R/v1/tokens/{id}/secrets/KIT_TOKEN_<ROLE>` `{ "value": "<PAT>" }`
     (and any other per-role secret). The root writes its descendants' bags
     with `secrets:write`; no value is ever returned.
3. **Per piece of work, with the role's token:** `POST R/v1/sessions`
   `{ "agent", "name"?, "work": { "prompt", "context" }, "workdir"? }`
   without the PAT in `env`. The session gets the role's bag (below
   create-time `env`, above runner secrets) and belongs to that token: it
   lists (`GET R/v1/sessions`), reads, resumes (`POST
   R/v1/sessions/{id}/resume`) and drives only its own sessions, and over
   ACP (`/v1/acp`, WebSocket or HTTP POST) loads, prompts and closes them.
   `POST R/v1/sessions/{id}/prompt`, `/stop` and `DELETE` stay
   administrative; a later turn goes over ACP `session/prompt`, a stop over
   `session/close`.
4. **Rotation:** `PUT` the new value as in step 2. A running session takes it
   at its next start, resume or turn after a request with the role's token
   names it (any `/v1/sessions/{id}/…` route, or `/v1/acp` at most every 30
   seconds).
5. **Offboarding a client:** `DELETE R/v1/tokens/{id}` with the root (`rig
   token revoke <id>`). Its descendants go too, and every session they
   created is stopped, archived and loses its copy of the bag; the answer
   lists them as `sessions`.

Webhook-triggered sessions (`/v1/agents/{agent}/…`) are created by the
runtime, not a token; the provider secret admits the request. ~~They get no
bag.~~ As built since: a trigger request may also carry a token as
`Authorization: Bearer`. It must be valid, bound to no session, hold
`session:create` and admit the agent (403 otherwise, 401 for an invalid one);
a session the trigger creates then belongs to it and gets its bag, like one
from `POST /v1/sessions`, and a pinned session (`?session=`) that token
created is resealed before the prompt is delivered. The token admits nothing
the provider secret does not: an existing session is still prompted whoever
created it. Without a token, per-role secrets come from the runner or the
trigger's `env` as before. This is how Agency's MR roles, which are triggered,
get their PATs from their child tokens' bags.

## Tests

- Mint, validate, expire, revoke cascade, subset rules for children.
- A copy of the data directory without tokens cannot decrypt any bag.
- Names readable, values never in responses or logs.
- Precedence and reseal on load; removed values logged.
- File secrets written with mode, absent from env.
- Opaque tokens unchanged.

## To verify

- ~~A Rust JOSE crate with JWE `ECDH-ES` on X25519 (`josekit` is the candidate);
  otherwise wrap with age and use JWS only for the signed claims inside.~~
  Resolved: `josekit` 0.11 has `ECDH-ES+A256KW` on X25519, but builds only with
  OpenSSL, aws-lc, or all eleven of its RustCrypto backends (RSA, P-256/384/521,
  secp256k1, Ed448, X448, PBKDF2, …: 47 new crates, among them a second
  generation of the RustCrypto stack). The runtime links ring and no C crypto
  library. Other crates (`jsonwebtoken`, `biscuit`, RustCrypto `jose-*`) have
  no ECDH-ES on X25519. The fallback is used: age around the JWS, with
  `ed25519-dalek` and `age`, both already in the tree.
- ~~Token length stays acceptable in `?token=` query strings (target under
  1 KB).~~ Resolved: a token with every claim set (label, three scopes, parent,
  two agents) is about 860 bytes; `jwt::tests` asserts under 1024.

## Status of the implementation

Landed: token format and validation, storage and denylist with cascade,
`/v1/tokens` API with the two new scopes, children with subset rules and bag
copy, `agents` at `POST /v1/sessions`, bag injection with precedence, sealed
copy and reseal, file secrets (Nix option, `secretFiles.json`, written at
start and resume), `rig token mint|list|show|revoke` and
`rig token secrets set|unset`; then JWTs on ACP over WebSocket and HTTP, the
web start form, SSH keys that carry their JWT's bag, revocation that retires
the revoked tokens' sessions, `rig runner rm` for JWT logins, and one
ownership rule for every token bound to no session.

Rules the spec left open, as built:

- Only the administrative token (opaque or JWT) mints roots; a non-admin
  minter must be a JWT with `tokens:mint`. Omitted scopes default to the
  minter's less `*`, `tokens:mint` and `secrets:write`; omitted `agents`,
  expiry and session default to the minter's.
- A JWT lists, shows and revokes itself and its descendants; the administrator
  sees every token, opaque ones included. Any token also revokes itself by its
  own id, the first 16 hex characters of the SHA-256 of its secret (what `rig
  runner rm` sends, since it cannot read a JWT's `jti`).
- Revoking empties the revoked bags, their SSH key bindings and the bag key
  kept for them. Every session the revoked tokens created (`tokenJti` for a
  JWT and its descendants, `creatorToken` for an opaque token) is **stopped
  and archived**, and its sealed copy of the bag is dropped first; an unbound
  one is deleted, one still being created is waited for. Files and the
  transcript stay for the administrator, who may still export or resume it
  (with no bag). Rationale: a revoked credential's work is over, nothing but
  the administrator could reach the session afterwards, and secrets must not
  outlive the token that brought them. `DELETE /v1/tokens/{id}` answers
  `{ "revoked": [ids], "sessions": [ids] }`.
- **Who reaches a session** is one function, `Token::reaches_session`, used
  by the HTTP routes (`require_bearer`'s enter routes, the session data
  routes), the WebSockets (`ws::may_enter`), the SSH server and ACP: the
  administrative token every session; a session-bound token its session; a
  JWT bound to none the sessions it created; any other token bound to none
  (a connect link, a non-administrative runner login) the sessions it
  created, recorded on the session as `creatorToken` (that token's id), and
  the sessions handed to it (`handedTo`): a connect ticket minted with
  `{ "session" }`, as a session page's "Connect an editor" does, hands that
  session to the token it redeems into, so the pinned `rig acp --session`
  the page shows keeps working.
  Sessions created before this rule have no `creatorToken` and only the
  administrator reaches them.
- Reseal happens on any request that carries the creating JWT on a
  `/v1/sessions/{id}/…` route, whatever that route then answers, and on
  `/v1/acp` for all of the token's sessions at most every 30 seconds (the
  session id is inside the JSON-RPC body there). A new value reaches a running
  process at its next start, resume or harness turn.
- File secret paths that are absolute, contain `..` or cross a symlink are
  refused (Nix fails the build for the first two; the runtime refuses all
  three). The write goes through a temp file and a rename.

- ACP (`/v1/acp`, the M1 transport) takes a non-administrative token as the
  WebSocket upgrade's bearer, cookie, subprotocol, query or
  `initialize._meta.sessionToken`. One bound to a session reaches that
  session; one bound to none, holding `acp`, reaches the sessions it may (a
  JWT: those it created; another session is answered as unknown) and creates
  sessions when it holds `session:create`. Its `agents` claim filters
  `_rig/agents` and the `model` option and is enforced at `session/new` with
  `_meta.rig.agent` and at the bind (`set_config_option`, `set_model`). Its bag
  goes into the session at `session/new`; an unbound session keeps it on the
  row until the bind. `session/load`, `session/prompt` and a bind reseal the
  bag from the caller. A recycled session restarts with its sealed bag and
  stays the token's. The HTTP (POST) transport of `/v1/acp` takes the same
  tokens (bearer, cookie or query; the subprotocol and first-message forms are
  WebSocket-only) under the same rules: each token gets its own ACP router,
  built for its scope as an upgrade's is, so its `acp-connection-id`s live
  there and another token's requests cannot reach them; every request
  validates the token first, and at most 256 tokens keep a router (the least
  recently used goes).
- The web UI's start form takes the administrative cookie, or a token bound to
  no session that holds `web` and `session:create` (a JWT pasted in Settings).
  The form offers that token's agents only, refuses others, and the session
  gets its bag and belongs to it. Prompting and stopping from the pages stay
  administrative.
- An SSH key bound to a JWT (`POST /v1/ssh-keys` with the JWT) keeps that
  JWT's bag key sealed to the runner key in the token's record
  (`sshBagKey`), so a session the key starts over SSH gets the bag at once,
  and entering one of the JWT's sessions over SSH reseals it. The sealed key
  goes with the last bound key and on revocation. A key bound before this
  change logs in without it until it is bound again (`rig runner add` does).
  See the ADR's amendment for the threat model.

## What's left

- The Firecracker backend passes no env, so neither bags nor file secrets (it
  is a stub; sessions it records are still owned by their creator).
- Agency moving to child tokens: its own repository; the calls are in "What
  Agency calls" above.
- A JWT does not reach sessions its descendants created.
- `POST /v1/sessions/{id}/prompt`, `/stop` and `DELETE` stay administrative;
  a non-administrative token drives turns and stops over ACP.
