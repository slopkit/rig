import { existsSync, lstatSync, readlinkSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

/** Join an absolute guest path onto a host session-root directory. */
function pathInRoot(root: string, guestPath: string): string {
  return join(root, ...guestPath.split("/").filter(Boolean));
}

/**
 * Guest path the session home is bound onto. Harness argv that leaves paths to
 * the guest (a `./`-prefixed `harness.json` `run` entry) resolves against this.
 */
export const GUEST_HOME = "/home/agent";

/** Guest working directory — the bind of the session's workdir. */
export const GUEST_WORKDIR = `${GUEST_HOME}/workdir`;

/** Host directory that bwrap binds onto `/nix/store`. */
export function nixStoreSource(rootStorePath: string): string {
  const marker = "/nix/store/";
  const i = rootStorePath.indexOf(marker);
  return i >= 0 ? rootStorePath.slice(0, i + marker.length - 1) : "/nix/store";
}

/** True when `absPath` exists in the session root (including store-absolute symlinks). */
function commandResolvesInRoot(root: string, absPath: string): boolean {
  const candidate = pathInRoot(root, absPath);
  let stat: ReturnType<typeof lstatSync>;
  try {
    stat = lstatSync(candidate);
  } catch {
    return false;
  }
  if (stat.isSymbolicLink()) {
    const target = readlinkSync(candidate);
    if (!target.startsWith("/")) {
      return existsSync(join(dirname(candidate), target));
    }
    if (existsSync(pathInRoot(root, target))) return true;
    if (target.startsWith("/nix/store/")) {
      return existsSync(join(nixStoreSource(root), target.slice("/nix/store/".length)));
    }
    return false;
  }
  return stat.isFile();
}

/** Bind the host command over a dangling store symlink in the session root. */
export function hostCommandOverlay(
  command: string[],
  rootStorePath?: string,
): string[] {
  const requested = command[0];
  if (!requested?.startsWith("/")) return [];
  if (rootStorePath && commandResolvesInRoot(rootStorePath, requested)) return [];
  const name = requested.slice(requested.lastIndexOf("/") + 1);
  const source = existsSync(requested) ? requested : Bun.which(name);
  if (!source) return [];
  try {
    const resolved = realpathSync(source);
    return ["--ro-bind", resolved, resolved];
  } catch {
    return ["--ro-bind", source, source];
  }
}

/** Set when the sandbox should keep the host environment for debugging. */
export function bwrapKeepHostEnv(): boolean {
  return process.env.RIG_BWRAP_KEEP_ENV === "1" || process.env.KIT_BWRAP_KEEP_ENV === "1";
}

/** Overlay host resolver files onto session-root placeholders. */
export function hostResolverBinds(): string[] {
  const out: string[] = [];
  for (const path of ["/etc/resolv.conf", "/etc/hosts"]) {
    if (existsSync(path)) out.push("--ro-bind", path, path);
  }
  return out;
}

/** TLS env for the CA bundle shipped by the base layer (`pkgs.cacert`). */
export const SESSION_TLS_ENV: Record<string, string> = {
  SSL_CERT_FILE: "/etc/ssl/certs/ca-bundle.crt",
  NIX_SSL_CERT_FILE: "/etc/ssl/certs/ca-bundle.crt",
  NODE_EXTRA_CA_CERTS: "/etc/ssl/certs/ca-bundle.crt",
};

/** Bind the Nix store that contains this root (shared `/data/store` or host). */
export function nixStoreBind(rootStorePath: string): string[] {
  return ["--ro-bind", nixStoreSource(rootStorePath), "/nix/store"];
}

export type BwrapResolveDeps = {
  env?: NodeJS.ProcessEnv;
  which?: (name: string) => string | null;
  exists?: (path: string) => boolean;
};

/** Host bubblewrap binary (`RIG_BWRAP` / `KIT_BWRAP`, PATH, or nix-portable's static bwrap). */
export function resolveBwrap(deps: BwrapResolveDeps = {}): string {
  const env = deps.env ?? process.env;
  const exists = deps.exists ?? ((p: string) => existsSync(p));
  const which = deps.which ?? ((name: string) => Bun.which(name));
  const override = env.RIG_BWRAP || env.KIT_BWRAP;
  if (override && override.length > 0) return override;
  const found = which("bwrap");
  if (found) return found;
  const home = env.HOME && env.HOME.length > 0 ? env.HOME : homedir();
  const npRoot = env.NP_LOCATION && env.NP_LOCATION.length > 0 ? env.NP_LOCATION : home;
  const candidates = [
    join(home, ".local", "bin", "bwrap"),
    join(npRoot, ".nix-portable", "bin", "bwrap"),
    join(npRoot, "bin", "bwrap"),
  ];
  for (const path of candidates) {
    if (exists(path)) return path;
  }
  throw new Error(
    "bubblewrap (bwrap) is not on PATH — install.sh links nix-portable's static bwrap, or set RIG_BWRAP=/path/to/bwrap",
  );
}

/** Hint when nix-portable bwrap cannot create a user namespace (Ubuntu 24.04 AppArmor). */
export function formatBwrapSpawnHint(stderr: string): string {
  if (!/setting up uid map: Permission denied/i.test(stderr)) return "";
  return (
    " AppArmor is blocking unprivileged user namespaces (Ubuntu 24.04+). " +
    "Run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0"
  );
}

export function bwrapEnterArgs(opts: {
  rootStorePath: string;
  homeDir: string;
  workdirHostPath: string;
  command: string[];
  /**
   * Drop the host environment (`--clearenv`) and hand the sandbox only
   * HOME/PATH/TERM plus `env`. On by default so host secrets — API tokens, SSH
   * agent sockets, CI credentials — never reach agent processes. Override for
   * one call with `false`, or globally with `RIG_BWRAP_KEEP_ENV=1`.
   */
  clearEnv?: boolean;
  /** Extra variables to set inside the sandbox (values are literal). */
  env?: Record<string, string>;
  /**
   * Run the command in its own PID namespace. Long-lived session services use
   * this so SIGTERM to bwrap reaps everything the service forked.
   */
  unsharePid?: boolean;
  /** Kill the sandbox when the runtime exits, instead of orphaning it. */
  dieWithParent?: boolean;
  /** Extra bwrap args inserted before the command (secretGuard socket bind). */
  extraArgs?: string[];
}): string[] {
  const bwrap = resolveBwrap();
  const clearEnv = (opts.clearEnv ?? true) && !bwrapKeepHostEnv();
  const overlay = hostCommandOverlay(opts.command, opts.rootStorePath);
  const command = (
    overlay.length === 3
      ? [overlay[1], ...opts.command.slice(1)]
      : opts.command
  ).map((part) =>
    part.startsWith("./") ? `${GUEST_HOME}/${part.slice(2)}` : part,
  );

  return [
    bwrap,
    ...(clearEnv ? ["--clearenv"] : []),
    ...(opts.unsharePid ? ["--unshare-pid"] : []),
    ...(opts.dieWithParent ? ["--die-with-parent"] : []),
    "--ro-bind",
    opts.rootStorePath,
    "/",
    ...hostResolverBinds(),
    "--dir",
    "/home",
    "--dir",
    GUEST_HOME,
    // Writable scratch — root /tmp is read-only under --ro-bind.
    "--tmpfs",
    "/tmp",
    "--dir",
    "/dev",
    "--dir",
    "/proc",
    "--dir",
    "/nix",
    "--dir",
    "/nix/store",
    ...nixStoreBind(opts.rootStorePath),
    "--bind",
    opts.homeDir,
    GUEST_HOME,
    "--dir",
    GUEST_WORKDIR,
    "--bind",
    opts.workdirHostPath,
    GUEST_WORKDIR,
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--chdir",
    GUEST_WORKDIR,
    "--setenv",
    "HOME",
    GUEST_HOME,
    "--setenv",
    "PATH",
    "/bin:/usr/bin",
    "--setenv",
    "TMPDIR",
    "/tmp",
    "--setenv",
    "XDG_CACHE_HOME",
    `${GUEST_HOME}/.cache`,
    "--setenv",
    "XDG_STATE_HOME",
    `${GUEST_HOME}/.local/state`,
    "--setenv",
    "XDG_DATA_HOME",
    `${GUEST_HOME}/.local/share`,
    ...Object.entries(SESSION_TLS_ENV).flatMap(([key, value]) => [
      "--setenv",
      key,
      value,
    ]),
    ...(clearEnv
      ? ["--setenv", "TERM", process.env.TERM || "xterm-256color"]
      : []),
    ...Object.entries(opts.env ?? {}).flatMap(([key, value]) => [
      "--setenv",
      key,
      value,
    ]),
    ...(opts.extraArgs ?? []),
    ...overlay,
    ...command,
  ];
}
