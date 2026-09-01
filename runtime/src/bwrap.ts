import { existsSync, readdirSync, realpathSync } from "node:fs";
import { join } from "node:path";

/** Bind the host command over a dangling store symlink in the session root. */
export function hostCommandOverlay(command: string[]): string[] {
  const requested = command[0];
  if (!requested?.startsWith("/")) return [];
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

/** Bind the session root's copied closure when present; otherwise the host store. */
export function nixStoreBind(rootStorePath: string): string[] {
  const embedded = join(rootStorePath, "nix", "store");
  const useEmbedded =
    existsSync(embedded) &&
    readdirSync(embedded).some((name) => name.includes("-"));
  const source = useEmbedded ? embedded : "/nix/store";
  return ["--ro-bind", source, "/nix/store"];
}

/** Host bubblewrap binary (`RIG_BWRAP` / `KIT_BWRAP` or `bwrap` on PATH). */
export function resolveBwrap(): string {
  const override = process.env.RIG_BWRAP || process.env.KIT_BWRAP;
  if (override && override.length > 0) return override;
  const found = Bun.which("bwrap");
  if (found) return found;
  throw new Error(
    "bubblewrap (bwrap) is not on PATH — install it (devenv includes pkgs.bubblewrap) or set RIG_BWRAP=/path/to/bwrap",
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
}): string[] {
  const bwrap = resolveBwrap();
  const clearEnv = (opts.clearEnv ?? true) && !bwrapKeepHostEnv();
  const overlay = hostCommandOverlay(opts.command);
  const command =
    overlay.length === 3
      ? [overlay[1], ...opts.command.slice(1)]
      : opts.command;

  return [
    bwrap,
    ...(clearEnv ? ["--clearenv"] : []),
    "--ro-bind",
    opts.rootStorePath,
    "/",
    "--dir",
    "/home",
    "--dir",
    "/home/agent",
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
    "/home/agent",
    "--dir",
    "/home/agent/workdir",
    "--bind",
    opts.workdirHostPath,
    "/home/agent/workdir",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--chdir",
    "/home/agent/workdir",
    "--setenv",
    "HOME",
    "/home/agent",
    "--setenv",
    "PATH",
    "/bin:/usr/bin",
    "--setenv",
    "TMPDIR",
    "/tmp",
    "--setenv",
    "XDG_CACHE_HOME",
    "/home/agent/.cache",
    "--setenv",
    "XDG_STATE_HOME",
    "/home/agent/.local/state",
    "--setenv",
    "XDG_DATA_HOME",
    "/home/agent/.local/share",
    ...(clearEnv
      ? ["--setenv", "TERM", process.env.TERM || "xterm-256color"]
      : []),
    ...Object.entries(opts.env ?? {}).flatMap(([key, value]) => [
      "--setenv",
      key,
      value,
    ]),
    ...overlay,
    ...command,
  ];
}
