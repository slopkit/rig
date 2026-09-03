import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";

/** Pinned official Nix tarball (single-user, no daemon). */
export const PINNED_NIX_VERSION = "2.31.2";

export type NixResolveDeps = {
  env?: NodeJS.ProcessEnv;
  which?: (name: string) => string | null;
  exists?: (path: string) => boolean;
  install?: (dest: string, version: string) => Promise<void>;
};

function dataHome(env: NodeJS.ProcessEnv): string {
  if (env.RIG_NIX_HOME && env.RIG_NIX_HOME.length > 0) return env.RIG_NIX_HOME;
  const xdg = env.XDG_DATA_HOME;
  if (xdg) return join(xdg, "rig", "nix");
  return join(homedir(), ".local", "share", "rig", "nix");
}

function nixBinary(prefix: string): string {
  return join(prefix, "bin", "nix");
}

/**
 * Prefer $NIX, then PATH, then a Rig-owned prefix. Install the pinned
 * official Nix into that prefix when it is missing.
 */
/** Argv with the resolved Nix binary as argv0. */
export async function nixCommand(
  args: string[],
  deps: NixResolveDeps = {},
): Promise<string[]> {
  return [await resolveNix(deps), ...args];
}

export async function resolveNix(deps: NixResolveDeps = {}): Promise<string> {
  const env = deps.env ?? process.env;
  const exists = deps.exists ?? ((p: string) => existsSync(p));
  const which = deps.which ?? ((name: string) => Bun.which(name));

  if (env.NIX && env.NIX.length > 0) return env.NIX;

  const onPath = which("nix");
  if (onPath) return onPath;

  const prefix = dataHome(env);
  const bin = nixBinary(prefix);
  if (exists(bin)) return bin;

  mkdirSync(prefix, { recursive: true });
  const install = deps.install ?? installOfficialNix;
  await install(prefix, PINNED_NIX_VERSION);
  if (!exists(bin) && deps.install) {
    // Test installers may write the binary themselves.
  }
  if (!exists(bin)) {
    throw new Error(
      `nix not found after install into ${prefix} — set NIX or install Nix`,
    );
  }
  return bin;
}

export function officialNixTarballUrl(version: string): string {
  return `https://releases.nixos.org/nix/nix-${version}/nix-${version}-x86_64-linux.tar.xz`;
}

async function installOfficialNix(dest: string, version: string): Promise<void> {
  const url = officialNixTarballUrl(version);
  const proc = Bun.spawn(
    [
      "sh",
      "-c",
      `curl -fsSL ${JSON.stringify(url)} | tar -xJ --strip-components=1 -C ${JSON.stringify(dest)}`,
    ],
    { stdout: "pipe", stderr: "pipe" },
  );
  const [code, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stderr).text(),
  ]);
  if (code !== 0) {
    throw new Error(`failed to install Nix ${version}: ${stderr.trim()}`);
  }
}
