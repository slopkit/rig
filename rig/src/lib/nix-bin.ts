import { chmodSync, existsSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { homedir } from "node:os";

/** Pinned DavHau nix-portable (virtual /nix, rootless). */
export const NIX_PORTABLE_VERSION = "v012";

export type NixResolveDeps = {
  env?: NodeJS.ProcessEnv;
  which?: (name: string) => string | null;
  exists?: (path: string) => boolean;
  install?: (dest: string, version: string) => Promise<void>;
};

type InstallTarget = {
  /** Directory passed to `install`. */
  prefix: string;
  /** Expected `nix` binary after install. */
  bin: string;
};

function homeDir(env: NodeJS.ProcessEnv): string {
  if (env.HOME && env.HOME.length > 0) return env.HOME;
  return homedir();
}

function dataHome(env: NodeJS.ProcessEnv): string {
  if (env.RIG_NIX_HOME && env.RIG_NIX_HOME.length > 0) return env.RIG_NIX_HOME;
  const xdg = env.XDG_DATA_HOME;
  if (xdg) return join(xdg, "rig", "nix");
  return join(homeDir(env), ".local", "share", "rig", "nix");
}

function localBinNix(env: NodeJS.ProcessEnv): string {
  if (env.RIG_NIX_BIN && env.RIG_NIX_BIN.length > 0) return env.RIG_NIX_BIN;
  return join(homeDir(env), ".local", "bin", "nix");
}

function nixBinary(prefix: string): string {
  return join(prefix, "bin", "nix");
}

function installTarget(env: NodeJS.ProcessEnv): InstallTarget {
  if (env.RIG_NIX_HOME && env.RIG_NIX_HOME.length > 0) {
    return { prefix: env.RIG_NIX_HOME, bin: nixBinary(env.RIG_NIX_HOME) };
  }
  const bin = localBinNix(env);
  return { prefix: dirname(bin), bin };
}

const CERT_CANDIDATES = [
  "/etc/ssl/certs/ca-certificates.crt",
  "/etc/ssl/certs/ca-bundle.crt",
  "/etc/pki/tls/certs/ca-bundle.crt",
  "/etc/ssl/cert.pem",
];

export const NIX_EXPERIMENTAL_LINE =
  "extra-experimental-features = nix-command flakes";

/** Enable nix-command + flakes for portable Nix (no /etc/nix/nix.conf). */
export function ensureNixExperimental(env: NodeJS.ProcessEnv = process.env): void {
  const current = env.NIX_CONFIG ?? "";
  if (/\bnix-command\b/.test(current) && /\bflakes\b/.test(current)) return;
  env.NIX_CONFIG = current.trim()
    ? `${current.trim()}\n${NIX_EXPERIMENTAL_LINE}`
    : NIX_EXPERIMENTAL_LINE;
}

/** Point Nix at a host CA bundle when the environment has none. */
export function ensureNixSsl(env: NodeJS.ProcessEnv = process.env): void {
  if (env.NIX_SSL_CERT_FILE && env.NIX_SSL_CERT_FILE.length > 0) return;
  for (const path of CERT_CANDIDATES) {
    if (existsSync(path)) {
      env.NIX_SSL_CERT_FILE = path;
      if (!env.SSL_CERT_FILE) env.SSL_CERT_FILE = path;
      return;
    }
  }
}

/** Argv with the resolved Nix binary as argv0. */
export async function nixCommand(
  args: string[],
  deps: NixResolveDeps = {},
): Promise<string[]> {
  return [
    await resolveNix(deps),
    "--extra-experimental-features",
    "nix-command flakes",
    ...args,
  ];
}

export function isNixPortableBinary(
  path: string,
  head?: Uint8Array,
): boolean {
  if (path.includes("nix-portable")) return true;
  const bytes = head ?? readFileSync(path).subarray(0, 2);
  return bytes.length >= 2 && bytes[0] === 0x23 && bytes[1] === 0x21;
}

/**
 * Prefer $NIX, then PATH, then ~/.local/bin/nix, then a Rig-owned prefix.
 * Install pinned nix-portable when it is missing (Linux only).
 */
export async function resolveNix(deps: NixResolveDeps = {}): Promise<string> {
  const env = deps.env ?? process.env;
  ensureNixSsl(env);
  ensureNixExperimental(env);
  const exists = deps.exists ?? ((p: string) => existsSync(p));
  const which = deps.which ?? ((name: string) => Bun.which(name));

  if (env.NIX && env.NIX.length > 0) return env.NIX;

  const onPath = which("nix");
  if (onPath) return onPath;

  const local = localBinNix(env);
  if (exists(local)) return local;

  const prefixed = nixBinary(dataHome(env));
  if (exists(prefixed)) return prefixed;

  const target = installTarget(env);
  mkdirSync(dirname(target.bin), { recursive: true });
  const install = deps.install ?? installNixPortable;
  await install(target.prefix, NIX_PORTABLE_VERSION);
  if (!exists(target.bin)) {
    throw new Error(
      `nix not found after install into ${target.bin} — set NIX or install Nix`,
    );
  }
  return target.bin;
}

export function portableNixUrl(platform: string, arch: string): string | null {
  if (platform !== "linux") return null;
  const asset =
    arch === "x64" || arch === "x86_64" || arch === "amd64"
      ? "nix-portable-x86_64"
      : arch === "arm64" || arch === "aarch64"
        ? "nix-portable-aarch64"
        : null;
  if (!asset) return null;
  return `https://github.com/DavHau/nix-portable/releases/download/${NIX_PORTABLE_VERSION}/${asset}`;
}

/** Path the default installer writes for a given `install(prefix)` dest. */
export function portableInstallPath(prefix: string): string {
  if (prefix.endsWith("/bin") || prefix.endsWith("\\bin")) return join(prefix, "nix");
  return join(prefix, "bin", "nix");
}

function linkLegacyNames(bin: string): void {
  const dir = dirname(bin);
  for (const name of ["nix-store", "nix-build", "nix-instantiate"]) {
    const dest = join(dir, name);
    try {
      if (!existsSync(dest)) symlinkSync(bin, dest);
    } catch {
      // Best-effort: nix-portable dispatches on argv0 when the link works.
    }
  }
}

async function installNixPortable(prefix: string, version: string): Promise<void> {
  const url = portableNixUrl(process.platform, process.arch);
  if (!url) {
    throw new Error(
      `no portable Nix for ${process.platform}/${process.arch} — install Nix to use rig pull/build`,
    );
  }
  const path = portableInstallPath(prefix);
  mkdirSync(dirname(path), { recursive: true });
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(`failed to download nix-portable ${version}: HTTP ${res.status}`);
  }
  writeFileSync(path, Buffer.from(await res.arrayBuffer()));
  chmodSync(path, 0o755);
  linkLegacyNames(path);
}
