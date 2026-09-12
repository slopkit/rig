/**
 * Secretspec values for a webhook.
 *
 * Provider auth (`auth.env`) and handler env come from the agent's secretspec
 * manifest, resolved on the supervisor host with the same SDK that session
 * inject uses (`rig/src/lib/session-secrets.ts`). The manifest lives in the
 * materialized agent home, which is a read-only Nix store path — nothing is
 * written and no secret value is ever on the image.
 */
import { join } from "node:path";

import { loadSecretsFromManifest } from "../../../rig/src/lib/session-secrets.ts";
import { runtimeLog } from "../log.ts";

/**
 * Every secretspec value declared by the agent (and its layer `extends`
 * chain). Returns `{}` when the agent declares no secrets, or when the SDK
 * cannot read the manifest — the caller answers 503 for the secret it needed.
 */
export function agentSecretValues(home: string): Record<string, string> {
  try {
    return loadSecretsFromManifest(join(home, "secretspec.toml"), home).values;
  } catch (e) {
    runtimeLog(
      `webhook secrets: cannot read ${join(home, "secretspec.toml")}: ${
        e instanceof Error ? e.message : String(e)
      }`,
    );
    return {};
  }
}
