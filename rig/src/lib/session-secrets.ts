/**
 * Load agent secrets for session enter / create.
 * Uses the secretspec SDK — never process.env for values.
 *
 * Values come from dotenv, then the env provider (always merged; dotenv
 * wins on overlap). Requiredness comes from each layer's **default**
 * profile (development is soft for devenv DX).
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { SecretSpec } from "secretspec";
import { parse as parseToml } from "smol-toml";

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

type ManifestToml = {
  project?: { extends?: unknown };
  profiles?: Record<string, Record<string, unknown>>;
};

function readManifest(path: string): ManifestToml | null {
  if (!existsSync(path)) return null;
  try {
    return parseToml(readFileSync(path, "utf8")) as ManifestToml;
  } catch {
    return null;
  }
}

function manifestExtends(manifest: ManifestToml): string[] {
  const value = manifest.project?.extends;
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

/** `profiles.default` descriptions, walking `extends` so layer copy wins. */
export function secretDescriptionsFromManifest(path: string): Record<string, string> {
  const manifest = readManifest(path);
  if (!manifest) return {};
  const out: Record<string, string> = {};
  for (const rel of manifestExtends(manifest)) {
    Object.assign(out, secretDescriptionsFromManifest(resolveExtendPath(path, rel)));
  }
  for (const [name, decl] of Object.entries(manifest.profiles?.default ?? {})) {
    const description = (decl as { description?: unknown } | null)?.description;
    if (typeof description === "string" && description) out[name] = description;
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

/**
 * Load every secret declared by one manifest (and its `extends` chain).
 *
 * `dotenvRoot` only picks the `.env` file for the dotenv provider; the manifest
 * itself may live anywhere, including a read-only Nix store path (that is how
 * the supervisor resolves webhook secrets for a pulled agent).
 */
export function loadSecretsFromManifest(
  path: string,
  dotenvRoot = process.cwd(),
): AgentSecrets {
  if (!existsSync(path)) return emptySecrets();

  const dotenv = loadValues(path, dotenvProvider(dotenvRoot));
  const fromEnv = loadValues(path, "env");
  // Always merge env. Materialized development profiles omit empty defaults,
  // so dotenv with no `.env` reports nothing missing and used to skip env.
  const values = { ...fromEnv.values, ...dotenv.values };
  const missing = [...new Set([...dotenv.missing, ...fromEnv.missing])].filter(
    (name) => !values[name],
  );

  const required = requiredSecretNames(path);
  const missingRequired = required.filter((name) => !values[name]);
  const descriptions = secretDescriptionsFromManifest(path);
  const hints: Record<string, string> = {};
  for (const name of missingRequired) {
    if (descriptions[name]) hints[name] = descriptions[name];
  }
  return { values, missing, missingRequired, hints };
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

export function loadAgentSecretsSync(repoRoot: string, agent: string): AgentSecrets {
  return loadSecretsFromManifest(agentSecretspecPath(repoRoot, agent), repoRoot);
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
