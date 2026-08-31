export function bwrapEnterArgs(opts: {
  rootStorePath: string;
  homeDir: string;
  workdirHostPath: string;
  command: string[];
  clearEnv?: boolean;
}): string[] {
  return [
    "bwrap",
    "--ro-bind",
    opts.rootStorePath,
    "/",
    "--bind",
    opts.homeDir,
    "/home/agent",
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
