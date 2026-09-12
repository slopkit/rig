/**
 * secret-guard: format-preserving fakes for SecretSpec values.
 * Map stays in supervisor memory and is served over a unix socket.
 */
import { createHmac } from "node:crypto";
import { existsSync, readFileSync, unlinkSync } from "node:fs";
import { createServer, type Server } from "node:net";
import { dirname, join } from "node:path";

export type SecretGuardConfig = {
  enabled: boolean;
  protect: string[];
  privileged: string[];
};

export type SecretPair = {
  name: string;
  real: string;
  fake: string;
};

/** Longest first so `github_pat_` wins over `ghp_`. */
export const SECRET_FAKE_PREFIXES = [
  "github_pat_",
  "glpat-",
  "gho_",
  "ghp_",
  "sk-",
] as const;

const ALPHABET =
  "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

const sockets = new Map<string, { server: Server; path: string }>();

export function readSecretGuardConfig(homeDir: string): SecretGuardConfig | null {
  const path = join(homeDir, "secret-guard.json");
  if (!existsSync(path)) return null;
  const parsed = JSON.parse(readFileSync(path, "utf8")) as {
    enabled?: unknown;
    protect?: unknown;
    privileged?: unknown;
  };
  if (parsed.enabled !== true) return null;
  if (!Array.isArray(parsed.protect) || parsed.protect.some((n) => typeof n !== "string")) {
    throw new Error("secret-guard.json: protect must be a string array");
  }
  if (
    parsed.privileged !== undefined &&
    (!Array.isArray(parsed.privileged) ||
      parsed.privileged.some((n) => typeof n !== "string"))
  ) {
    throw new Error("secret-guard.json: privileged must be a string array");
  }
  return {
    enabled: true,
    protect: parsed.protect,
    privileged: parsed.privileged ?? [],
  };
}

export function fakeSecret(sessionId: string, name: string, real: string): string {
  const prefix = SECRET_FAKE_PREFIXES.find((p) => real.startsWith(p)) ?? "";
  const restLen = real.length - prefix.length;
  if (restLen <= 0) return prefix.slice(0, real.length);
  let bytes = createHmac("sha256", sessionId).update(name).digest();
  let rest = "";
  while (rest.length < restLen) {
    for (const b of bytes) rest += ALPHABET[b % ALPHABET.length]!;
    bytes = createHmac("sha256", sessionId).update(bytes).digest();
  }
  return prefix + rest.slice(0, restLen);
}

export function buildSecretMap(
  sessionId: string,
  protect: string[],
  values: Record<string, string>,
): SecretPair[] {
  const pairs: SecretPair[] = [];
  const fakes = new Set<string>();
  const reals = new Set<string>();
  for (const name of protect) {
    const real = values[name];
    if (!real) continue;
    reals.add(real);
  }
  for (const name of protect) {
    const real = values[name];
    if (!real) continue;
    const fake = fakeSecret(sessionId, name, real);
    if (fake === real) {
      throw new Error(`secret-guard: fake for ${name} equals the real value`);
    }
    if (fakes.has(fake)) {
      throw new Error(`secret-guard: fake collision for ${name}`);
    }
    if (reals.has(fake)) {
      throw new Error(`secret-guard: fake for ${name} collides with another real`);
    }
    fakes.add(fake);
    pairs.push({ name, real, fake });
  }
  return pairs;
}

export function serializeSecretMap(pairs: SecretPair[]): string {
  return pairs.map((p) => `${p.name}\t${p.real}\t${p.fake}\n`).join("");
}

export function guestSecretEnv(
  config: SecretGuardConfig,
  processId: string,
  values: Record<string, string>,
  map: SecretPair[],
): Record<string, string> {
  const privileged = config.privileged.includes(processId);
  const byName = new Map(map.map((p) => [p.name, p]));
  const out = { ...values };
  for (const name of config.protect) {
    const pair = byName.get(name);
    if (!pair) continue;
    out[name] = privileged ? pair.real : pair.fake;
  }
  return out;
}

export function secretGuardSocketPath(homeDir: string): string {
  return join(dirname(homeDir), "secret-guard.sock");
}

export async function ensureSecretGuardSocket(
  sessionId: string,
  sockPath: string,
  pairs: SecretPair[],
): Promise<void> {
  const existing = sockets.get(sessionId);
  if (existing) return;
  try {
    unlinkSync(sockPath);
  } catch {
    /* missing is fine */
  }
  const payload = serializeSecretMap(pairs);
  const server = createServer((conn) => {
    conn.write(payload);
    conn.end();
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(sockPath, () => resolve());
  });
  sockets.set(sessionId, { server, path: sockPath });
}

export function stopSecretGuardSocket(sessionId: string): void {
  const existing = sockets.get(sessionId);
  if (!existing) return;
  sockets.delete(sessionId);
  existing.server.close();
  try {
    unlinkSync(existing.path);
  } catch {
    /* already gone */
  }
}

export type SecretGuardBwrap = {
  env: Record<string, string>;
  extraArgs: string[];
};

export async function applySecretGuard(opts: {
  sessionId: string;
  homeDir: string;
  rootStorePath: string;
  processId: string;
  env: Record<string, string>;
  raw?: boolean;
}): Promise<SecretGuardBwrap> {
  if (opts.raw) return { env: opts.env, extraArgs: [] };
  const config = readSecretGuardConfig(opts.homeDir);
  if (!config) return { env: opts.env, extraArgs: [] };
  const soHost = join(opts.rootStorePath, "lib", "libsecretguard.so");
  if (!existsSync(soHost)) return { env: opts.env, extraArgs: [] };
  const map = buildSecretMap(opts.sessionId, config.protect, opts.env);
  if (map.length === 0) return { env: opts.env, extraArgs: [] };
  const sockHost = secretGuardSocketPath(opts.homeDir);
  await ensureSecretGuardSocket(opts.sessionId, sockHost, map);
  const env = guestSecretEnv(config, opts.processId, opts.env, map);
  const preload = env.LD_PRELOAD
    ? `/lib/libsecretguard.so:${env.LD_PRELOAD}`
    : "/lib/libsecretguard.so";
  return {
    env: {
      ...env,
      LD_PRELOAD: preload,
      RIG_SECRET_GUARD_SOCK: "/run/secret-guard.sock",
    },
    extraArgs: [
      // Root is `--ro-bind`; `--dir /run` cannot mkdir. Match `/tmp`.
      "--tmpfs",
      "/run",
      "--bind",
      sockHost,
      "/run/secret-guard.sock",
    ],
  };
}
