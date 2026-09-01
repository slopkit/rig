/**
 * Load agent secrets for session enter / create.
 * Uses the secretspec SDK — never process.env for values.
 *
 * Values come from dotenv then the env provider. Requiredness comes from
 * each layer's **default** profile (development is soft for devenv DX).
 */
import { existsSync } from "node:fs";
import { join } from "node:path";
import { SecretSpec } from "secretspec";

export type AgentSecrets = {
  values: Record<string, string>;
  /** Declared secrets with no usable value (any profile). */
  missing: string[];
  /** Layer `profiles.default` required secrets that are still empty. */
  missingRequired: string[];
};

export function agentSecretspecPath(repoRoot: string, agent: string): string {
  return join(repoRoot, "agents", agent, "secretspec.toml");
}

function dotenvProvider(repoRoot: string): string {
  const envFile = [join(repoRoot, ".env"), join(process.cwd(), ".env")].find((p) =>
    existsSync(p),
  );
  return envFile ? `dotenv://${envFile}` : "dotenv";
}

function collectValues(
  secrets: Record<string, { get(): string | null }>,
): { values: Record<string, string>; missing: string[] } {
  const values: Record<string, string> = {};
  const missing: string[] = [];
  for (const [name, secret] of Object.entries(secrets)) {
    const value = secret.get();
    if (value && value.length > 0) values[name] = value;
    else missing.push(name);
  }
  return { values, missing };
}

function loadValues(path: string, provider: string): { values: Record<string, string>; missing: string[] } {
  const resolved = SecretSpec.builder()
    .withPath(path)
    .withProfile("development")
    .withProvider(provider)
    .withReason("kit session secrets")
    .load();
  try {
    return collectValues(resolved.secrets);
  } finally {
    resolved.dispose();
  }
}

/** Names marked `required = true` on the layer default profile. */
export function requiredSecretNames(path: string): string[] {
  const report = SecretSpec.builder()
    .withPath(path)
    .withProfile("default")
    .withNoValues(true)
    .withReason("kit session required-secrets check")
    .report();
  return report.secrets.filter((s) => s.required).map((s) => s.name).sort();
}

export function loadAgentSecretsSync(repoRoot: string, agent: string): AgentSecrets {
  const path = agentSecretspecPath(repoRoot, agent);
  if (!existsSync(path)) {
    return { values: {}, missing: [], missingRequired: [] };
  }

  const dotenv = loadValues(path, dotenvProvider(repoRoot));
  let values = dotenv.values;
  let missing = dotenv.missing;
  if (missing.length > 0) {
    const fromEnv = loadValues(path, "env");
    values = { ...fromEnv.values, ...dotenv.values };
    missing = dotenv.missing.filter((name) => !values[name]);
  }

  const required = requiredSecretNames(path);
  const missingRequired = required.filter((name) => !values[name]);
  return { values, missing, missingRequired };
}

export async function loadAgentSecrets(
  repoRoot: string,
  agent: string,
): Promise<AgentSecrets> {
  return loadAgentSecretsSync(repoRoot, agent);
}

/** Extra context when a well-known provider fails without its key. */
const SECRET_HINTS: Record<string, string> = {
  DEEPSEEK_API_KEY:
    'DeepSeek returns "Unauthorized: Authentication Fails (governor)" without this key',
};

export function formatMissingRequired(names: string[]): string {
  const hints = names
    .map((name) => SECRET_HINTS[name])
    .filter((h): h is string => Boolean(h));
  return (
    `missing required secrets: ${names.join(", ")} — ` +
    "copy .env.example to .env (or export them) for the layers on this agent" +
    (hints.length ? `. ${hints.join("; ")}` : "")
  );
}

export function assertRequiredSecrets(secrets: AgentSecrets): void {
  if (secrets.missingRequired.length === 0) return;
  throw new Error(formatMissingRequired(secrets.missingRequired));
}
