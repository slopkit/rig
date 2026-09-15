import { existsSync, readdirSync, statSync } from "node:fs";
import { isAbsolute, resolve } from "node:path";

export const DEFAULT_WORKSPACE_URL =
  "https://gitlab.techtailors.net/slopkit/rig-workspace.git";

export const DEFAULT_WORKSPACE_DIR = "rig-workspace";

export type GitResult = {
  exitCode: number;
  stdout: string;
  stderr: string;
};

export type InitWorkspaceOpts = {
  dest?: string;
  url?: string;
  cwd?: string;
  git?: (argv: string[]) => Promise<GitResult>;
};

export type InitWorkspaceResult = {
  dest: string;
  url: string;
};

async function defaultGit(argv: string[]): Promise<GitResult> {
  const proc = Bun.spawn(["git", ...argv], {
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
    proc.exited,
  ]);
  return { exitCode, stdout, stderr };
}

export async function initWorkspace(
  opts: InitWorkspaceOpts = {},
): Promise<InitWorkspaceResult> {
  const cwd = opts.cwd ?? process.cwd();
  const url = opts.url ?? DEFAULT_WORKSPACE_URL;
  const destName = opts.dest ?? DEFAULT_WORKSPACE_DIR;
  if (destName.startsWith("-")) {
    throw new Error("destination must not start with '-'");
  }
  if (url.startsWith("-")) {
    throw new Error("url must not start with '-'");
  }

  const dest = isAbsolute(destName) ? destName : resolve(cwd, destName);
  if (existsSync(dest)) {
    const st = statSync(dest);
    if (!st.isDirectory() || readdirSync(dest).length > 0) {
      throw new Error(`destination '${destName}' exists and is not empty`);
    }
  }

  const git = opts.git ?? defaultGit;
  const result = await git(["clone", "-q", "--", url, dest]);
  if (result.exitCode !== 0) {
    const detail =
      result.stderr.trim() || result.stdout.trim() || `exit ${result.exitCode}`;
    throw new Error(`git clone failed: ${detail}`);
  }
  return { dest, url };
}

export function workspaceDestLabel(dest?: string): string {
  return dest ?? DEFAULT_WORKSPACE_DIR;
}
