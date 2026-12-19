# Design: JWT runtime tokens, secret bags, file secrets

**Status:** Implemented in part (see "Status of the implementation")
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
`rig token secrets set|unset`.

Rules the spec left open, as built:

- Only the administrative token (opaque or JWT) mints roots; a non-admin
  minter must be a JWT with `tokens:mint`. Omitted scopes default to the
  minter's less `*`, `tokens:mint` and `secrets:write`; omitted `agents`,
  expiry and session default to the minter's.
- A JWT lists, shows and revokes itself and its descendants; the administrator
  sees every token, opaque ones included.
- Revoking empties the revoked bags and their SSH key bindings. Sessions the
  token created keep their sealed copy and keep running.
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
  stays the token's. The HTTP (POST) transport of `/v1/acp` stays
  administrative.

Left:

- The web UI's create form is administrative-only (cookie must be the admin
  token), so there is no caller bag or `agents` list to apply; accepting a JWT
  cookie there is a separate change.
- A JWT does not reach sessions its descendants created over ACP.
- The Firecracker backend passes no env, so neither bags nor file secrets.
- Agency moving to child tokens (its own repository).
