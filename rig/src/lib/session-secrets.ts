/**
 * Load agent secrets for session enter / create.
 * Uses the secretspec SDK — never process.env for values.
 *
 * Values come from dotenv then the env provider. Requiredness comes from
 * each layer's **default** profile (development is soft for devenv DX).
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { SecretSpec } from "secretspec";

export type AgentSecrets = {
  values: Record<string, string>;
  /** Declared secrets with no usable value (any profile). */
  missing: string[];
  /** Layer `profiles.default` required secrets that are still empty. */
  missingRequired: string[];
  /** Layer `profiles.default` descriptions for missing required secrets. */
  hints: Record<string, string>;
};

const emptySecrets = (): AgentSecrets => ({
  values: {},
  missing: [],
  missingRequired: [],
  hints: {},
});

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
    .withReason("rig session secrets")
    .load();
  try {
    return collectValues(resolved.secrets);
  } finally {
    resolved.dispose();
  }
}

function resolveExtendPath(fromManifest: string, rel: string): string {
  const base = join(dirname(fromManifest), rel);
  const asFile = base.endsWith(".toml") ? base : join(base, "secretspec.toml");
  return asFile;
}

/** `profiles.default` descriptions, walking `extends` so layer copy wins. */
export function secretDescriptionsFromManifest(path: string): Record<string, string> {
  if (!existsSync(path)) return {};
  const text = readFileSync(path, "utf8");
  const out: Record<string, string> = {};
  const extendsBlock = text.match(/extends\s*=\s*\[([^\]]*)\]/s);
  if (extendsBlock) {
    for (const m of extendsBlock[1].matchAll(/"([^"]+)"/g)) {
      Object.assign(out, secretDescriptionsFromManifest(resolveExtendPath(path, m[1])));
    }
  }
  const section = text.match(/\[profiles\.default\]([\s\S]*?)(?=\n\[|$)/);
  if (!section) return out;
  for (const line of section[1].split("\n")) {
    const m = line.match(/^([A-Z][A-Z0-9_]*)\s*=\s*\{([^}]*)\}/);
    if (!m) continue;
    const desc = m[2].match(/description\s*=\s*"([^"]*)"/);
    if (desc?.[1]) out[m[1]] = desc[1];
  }
  return out;
}

/** Names marked `required = true` on the layer default profile. */
export function requiredSecretNames(path: string): string[] {
  const report = SecretSpec.builder()
    .withPath(path)
    .withProfile("default")
    .withProvider("env")
    .withNoValues(true)
    .withReason("rig session required-secrets check")
    .report();
  return report.secrets.filter((s) => s.required).map((s) => s.name).sort();
}

export function loadAgentSecretsSync(repoRoot: string, agent: string): AgentSecrets {
  const path = agentSecretspecPath(repoRoot, agent);
  if (!existsSync(path)) return emptySecrets();
  return loadSecretsFromManifest(path, repoRoot);
}

/** Merge manifests in order: later sources win per name, earlier ones fill gaps. */
function mergeSecrets(parts: AgentSecrets[]): AgentSecrets {
  const values: Record<string, string> = {};
  const missing = new Set<string>();
  const missingRequired = new Set<string>();
  const hints: Record<string, string> = {};
  for (const part of parts) {
    Object.assign(values, part.values);
    for (const name of part.missing) missing.add(name);
    for (const name of part.missingRequired) missingRequired.add(name);
    Object.assign(hints, part.hints);
  }
  for (const name of Object.keys(values)) {
    missing.delete(name);
    missingRequired.delete(name);
  }
  for (const name of Object.keys(hints)) {
    if (!missingRequired.has(name)) delete hints[name];
  }
  return {
    values,
    missing: [...missing].sort(),
    missingRequired: [...missingRequired].sort(),
    hints,
  };
}

/**
 * Session secrets: the workspace agent manifest merged with the session home
 * `secretspec.toml` (pulled agents). Either side may declare names the other
 * does not; the home manifest wins on the same name.
 */
export function loadSessionSecrets(
  repoRoot: string,
  agent: string,
  homeDir?: string,
): AgentSecrets {
  const parts: AgentSecrets[] = [];
  const workspace = agentSecretspecPath(repoRoot, agent);
  if (existsSync(workspace)) parts.push(loadSecretsFromManifest(workspace, repoRoot));
  if (homeDir) {
    const home = join(homeDir, "secretspec.toml");
    if (existsSync(home)) parts.push(loadSecretsFromManifest(home, repoRoot));
  }
  return parts.length === 0 ? emptySecrets() : mergeSecrets(parts);
}

function loadSecretsFromManifest(path: string, repoRoot: string): AgentSecrets {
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
  const descriptions = secretDescriptionsFromManifest(path);
  const hints: Record<string, string> = {};
  for (const name of missingRequired) {
    if (descriptions[name]) hints[name] = descriptions[name];
  }
  return { values, missing, missingRequired, hints };
}

export async function loadAgentSecrets(
  repoRoot: string,
  agent: string,
): Promise<AgentSecrets> {
  return loadAgentSecretsSync(repoRoot, agent);
}

export function formatMissingRequired(
  names: string[],
  hints: Record<string, string> = {},
): string {
  const extra = names
    .map((name) => hints[name])
    .filter((h): h is string => Boolean(h));
  return (
    `missing required secrets: ${names.join(", ")} — ` +
    "copy .env.example to .env (or export them) for the layers on this agent" +
    (extra.length ? `. ${extra.join("; ")}` : "")
  );
}

export function assertRequiredSecrets(secrets: AgentSecrets): void {
  if (secrets.missingRequired.length === 0) return;
  throw new Error(formatMissingRequired(secrets.missingRequired, secrets.hints));
}
