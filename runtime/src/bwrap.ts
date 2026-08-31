/** Set when the sandbox should keep the host environment for debugging. */
export function bwrapKeepHostEnv(): boolean {
  return process.env.KIT_BWRAP_KEEP_ENV === "1";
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
   * one call with `false`, or globally with `KIT_BWRAP_KEEP_ENV=1`.
   */
  clearEnv?: boolean;
  /** Extra variables to set inside the sandbox (values are literal). */
  env?: Record<string, string>;
}): string[] {
  const bwrap = process.env.KIT_BWRAP || Bun.which("bwrap") || "bwrap";
  const clearEnv = (opts.clearEnv ?? true) && !bwrapKeepHostEnv();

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
    "--dir",
    "/tmp",
    "--dir",
    "/dev",
    "--dir",
    "/proc",
    "--dir",
    "/nix",
    "--dir",
    "/nix/store",
    "--ro-bind",
    "/nix/store",
    "/nix/store",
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
    ...(clearEnv
      ? ["--setenv", "TERM", process.env.TERM || "xterm-256color"]
      : []),
    ...Object.entries(opts.env ?? {}).flatMap(([key, value]) => [
      "--setenv",
      key,
      value,
    ]),
    ...opts.command,
  ];
}
