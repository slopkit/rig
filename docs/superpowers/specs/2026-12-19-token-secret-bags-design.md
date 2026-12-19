# Design: JWT runtime tokens, secret bags, file secrets

**Status:** Draft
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

Nested JWT: JWS (EdDSA, runner ed25519 identity) inside JWE (`ECDH-ES+A256KW`
with the runner's X25519 key, `A256GCM`). The JWE header carries `kid` (runner
DID) so a client can tell which runner a token belongs to.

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
validator tries JWT when the string has five dot-separated parts.

## Storage

`runner/tokens/<jti>.json`: `{ hash, parent, label, createdAt, bagRecipient,
secrets: { <name>: <age ciphertext to bagRecipient> } }`. Names are the keys,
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
`env_sealed` for new sessions. On any request carrying the token for that
session (`session/load`, prompt, resume), re-resolve and reseal. A value that
disappeared is removed and logged by name.

## File secrets

Layer syntax:

```nix
secrets.CODEX_AUTH = { file = ".codex/auth.json"; mode = "0600"; };
```

Materialized into the secretspec manifest as metadata. At start and resume the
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

- A Rust JOSE crate with JWE `ECDH-ES` on X25519 (`josekit` is the candidate);
  otherwise wrap with age and use JWS only for the signed claims inside.
- Token length stays acceptable in `?token=` query strings (target under 1 KB).
