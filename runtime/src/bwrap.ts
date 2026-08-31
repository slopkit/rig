export function bwrapEnterArgs(opts: {
  rootStorePath: string;
  homeDir: string;
  workdirHostPath: string;
  command: string[];
  clearEnv?: boolean;
}): string[] {
  const bwrap = process.env.KIT_BWRAP || Bun.which("bwrap") || "bwrap";

  return [
    bwrap,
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
    ...opts.command,
  ];
}
