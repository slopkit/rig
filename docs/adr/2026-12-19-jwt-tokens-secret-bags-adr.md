# ADR: Runtime tokens become encrypted JWTs that unlock per-token secret bags

**Status:** Accepted
**Date:** 2026-12-19
**Deciders:** SlopKit maintainers
**Related:** [T3 Code box ADR](./2026-12-19-t3-code-box-adr.md), [Universal addresses and encrypted overlays ADR](./2026-11-29-universal-address-oci-images-adr.md), spec: [token secret bags](../superpowers/specs/2026-12-19-token-secret-bags-design.md)

## Context

Runtime tokens are opaque strings. `runner/tokens.json` maps the SHA-256 of
each one to scopes, an optional `sessionId`, an expiry, a label and bound SSH
keys. Nothing else can hang off a token: no allowed agents, no secrets.

Secrets reach sessions in three ways: layer-declared secretspec values from the
workspace `.env` or the runner's process env, create-time `env` (age-sealed to
the runner key at rest), and fixed context values. Agency passes per-role GitLab
tokens in every create request's `env` and uses the admin token to do it.

Users of a shared runner, Agency's per-client roles and a laptop driving a VPS
all need secrets that belong to *a caller*, not to the runner and not to one
session.

## Decision

New runtime tokens are JWTs: signed by the runner's ed25519 identity
(EdDSA), then encrypted to the runner (age to its key, the seal create-time
env already uses; see "Amendment"). Clients hold them as opaque strings; only
the issuing runner can read them. Each token may own a
**secret bag** stored on the runner, encrypted to a key pair whose private half
only the token carries.

1. **Claims.** `sub`, `jti`, `iat`, `exp`, `scopes`, `sid` (session binding),
   `parent` (the `jti` that minted it), `agents` (an allow-list), `bagIdentity`
   (the private half of a per-token X25519 key pair).
2. **Bags live on the runner.** The runner stores the bag's public key and each
   value encrypted to it (age, X25519). Anyone allowed to write can add a value
   without the token; reading takes both the token and the runner's private key
   (to open the JWE that carries `bagIdentity`).
3. **Names are public, values never.** `GET /v1/tokens/{id}` and `rig token
   show` list secret names. No API returns a value.
4. **Whole bag, fixed precedence.** A session created with a token gets its
   whole bag. Precedence, lowest to highest: runner-level secrets < token bag <
   create-time `env`; context env and fixed values keep their places above.
5. **Live sessions keep a sealed copy.** At create time the resolved bag is
   sealed to the runner key with the session, like `env_sealed`, so sessions
   resume without a caller. Whenever a request carries the token, the bag is
   re-resolved and the copy replaced.
6. **Writers.** The admin; a holder of `secrets:write` for its own bag and its
   descendants' bags.
7. **Child tokens.** A token with the new `tokens:mint` scope mints children through
   `POST /v1/tokens`. A child's scopes, `agents` and `exp` are subsets of its
   parent's. Its bag starts as a copy of the parent's, re-encrypted under the
   child's own key, and is independent afterwards. Revoking a token revokes its
   descendants.
8. **File secrets.** Layers may declare a secret as a file in the session home;
   the value comes from whichever source wins precedence.
9. **Old tokens stay.** Opaque tokens, tickets, device-flow tokens and the
   admin `RIG_RUNTIME_TOKEN` keep working unchanged and have no bags. Nothing is
   deprecated yet.

## Normative rules

1. The runner is the only issuer. No offline minting, no client-held signing
   keys.
2. A copy of the runner's data directory alone must not reveal any bag value.
   (Amended below: two copies need only the runner key, which lives in the
   data directory: live sessions' sealed bags, and the bag key of a JWT that
   has an SSH key bound.)
3. Bag values never appear in logs, API responses, transcripts or overlays.
4. A child never exceeds its parent: scopes, agents, expiry.
5. Revocation is a `jti` denylist checked on every request and cascades to
   descendants.

## Threat model

Protected: theft of the data directory, backups or `tokens.json` (bags need the
token; see the 2026-12-19 amendment for JWTs with a bound SSH key). Limited: a leaked token can create sessions that receive the bag, but
cannot read values through the API. Accepted: the runner operator or root at
runtime sees plaintext, because the runtime injects it. Live sessions' sealed
copies need only the runner key; that is the price of unattended resume.

Protection from the operator needs confidential VMs and attestation; see the
T3 Code box ADR, future work.

## Alternatives considered

1. **Signed JWT (JWS) only.** Claims are base64url and readable by any holder;
   a bag key in it would leak with the token. Rejected.
2. **Bag inside the token** (stateless JWE). Rejected: every value change needs
   a new token, tokens grow by kilobytes (a Codex `auth.json`), and `?token=`
   query strings and headers have limits.
3. **Filter the bag by the agent's declared secretspec names.** Least
   privilege, but Agency and file secrets want undeclared values passed through.
   Rejected; `agents` on the token is the restriction instead.
4. **Resume only on a request that carries the token.** Keeps live sessions
   undecryptable at rest. Rejected: runtime restarts, service restarts and
   webhook-driven work would park sessions indefinitely.
5. **Hard cut to JWT.** Rejected: no major release is planned; both formats
   are accepted until a later decision.

## Amendment (2026-12-19, implementation)

The token is a JWS sealed with age, not a JWE: the spec's fallback. `josekit`,
the one maintained Rust crate with JWE `ECDH-ES` on X25519, builds only with
OpenSSL, aws-lc, or every one of its RustCrypto backends (47 new crates,
RSA and the NIST curves among them); the runtime links ring and no C crypto
library. The seal gives the same property (only the runner opens the claims)
and the JWS inside is standard (`jwt::compact_jws` rebuilds it). Tokens start
`rigjwt1.` and stay under a kilobyte. Details in the spec.

## Amendment (2026-12-19, finishing M6)

**SSH keys carry their JWT's bag.** An SSH key logs in as the token it is
bound to, but a login carries no token, so a session a JWT's key started got
an empty bag until the JWT itself came by. Binding a key to a JWT (`POST
/v1/ssh-keys` with that JWT) now also stores the JWT's `bagIdentity` sealed
to the runner key in the token's record (`sshBagKey`); a login with the key
opens it, and sessions the key starts get the bag at once. The holder asks for
this by binding the key: the runner holding the bag key on the key's behalf is
what a login without the token needs. The sealed key goes with the last bound
key and on revocation. Alternatives rejected: sealing to the user's SSH key
(the runner never holds its private half), keeping the key in memory only
(lost on every restart, which is when sessions resume).

Threat model, changed: a copy of the data directory *with* `runner/identity`
opens the bag of every JWT that has an SSH key bound, as it already opens the
sealed bag copies of live sessions. A copy without `runner/identity`, or the
bags of JWTs without bound keys, still reveal nothing. Operators who back up
the data directory should keep `runner/identity` out of that backup, or not
bind SSH keys to JWTs whose bags matter.

**Revocation retires sessions.** Revoking a token stops and archives every
session it or a descendant created, after dropping the session's sealed copy
of the bag; unbound sessions are deleted. Files and transcript stay for the
administrator. Keeping them running (the first implementation) let a revoked
token's secrets keep working in sessions nobody but the administrator could
reach any more.

**Who reaches a session.** One rule (`Token::reaches_session`) for every
surface: the administrator every session, a session-bound token its session,
any other token the sessions it created. Opaque tokens bound to no session (a
connect link's, since M4c able to list and resume every session through the
routes `rig shell` uses) now record themselves as a session's `creatorToken`
and reach only those, plus a session an administrator hands them (a connect
ticket minted on that session's page). Sessions created before this have no creator and only
the administrator reaches them.

## Consequences

- Agency can stop using the admin token and stop sending PATs per request.
- A laptop driving a VPS carries its own credentials in a bag instead of the
  VPS's `.env`.
- The runtime gains a second token format to validate (and no JOSE library:
  `ed25519-dalek` and `age` were already in the tree).
- Bags are lost if a token is lost; the admin rewrites them for a new token.
