/**
 * Load agent secrets for session enter (kit shell / attach).
 * Uses the secretspec SDK — never process.env for values.
 */
import { existsSync } from "node:fs";
import { join } from "node:path";
import { SecretSpec } from "secretspec";

export type AgentSecrets = {
  values: Record<string, string>;
  missing: string[];
};

export function agentSecretspecPath(repoRoot: string, agent: string): string {
  return join(repoRoot, "agents", agent, "secretspec.toml");
}

function loadFromProvider(path: string, provider: string): AgentSecrets {
  const resolved = SecretSpec.builder()
    .withPath(path)
    .withProfile("development")
    .withProvider(provider)
    .withReason("kit session enter")
    .load();

  try {
    const values: Record<string, string> = {};
    const missing: string[] = [];
    for (const [name, secret] of Object.entries(resolved.secrets)) {
      const value = secret.get();
      if (value && value.length > 0) values[name] = value;
      else missing.push(name);
    }
    return { values, missing };
  } finally {
    resolved.dispose();
  }
}

export function loadAgentSecretsSync(repoRoot: string, agent: string): AgentSecrets {
  const path = agentSecretspecPath(repoRoot, agent);
  if (!existsSync(path)) return { values: {}, missing: [] };

  const envFile = [join(repoRoot, ".env"), join(process.cwd(), ".env")].find((p) =>
    existsSync(p),
  );
  const dotenv = loadFromProvider(path, envFile ? `dotenv://${envFile}` : "dotenv");
  if (dotenv.missing.length === 0) return dotenv;

  const fromEnv = loadFromProvider(path, "env");
  const values = { ...fromEnv.values, ...dotenv.values };
  const missing = dotenv.missing.filter((name) => !values[name]);
  return { values, missing };
}

export async function loadAgentSecrets(
  repoRoot: string,
  agent: string,
): Promise<AgentSecrets> {
  return loadAgentSecretsSync(repoRoot, agent);
}

/** DeepSeek's 401 text when the key is missing or the request hits the wrong API. */
export const DEEPSEEK_GOVERNOR_HINT =
  'DEEPSEEK_API_KEY is empty — DeepSeek returns "Unauthorized: Authentication Fails (governor)". ' +
  "Copy .env.example to .env and set a key from https://platform.deepseek.com";

export function assertDeepseekKey(secrets: AgentSecrets): void {
  if (secrets.missing.includes("DEEPSEEK_API_KEY")) {
    throw new Error(DEEPSEEK_GOVERNOR_HINT);
  }
}
