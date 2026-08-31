import {
  cpSync,
  existsSync,
  mkdirSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

export type WorkdirSpec =
  | { kind: "host"; path: string }
  | { kind: "clone"; url: string; ref?: string }
  | { kind: "persistent"; name: string };

export type SessionFsLayout = {
  sessionDir: string;
  homeDir: string;
  workdirDir: string;
  rootPathFile: string;
  metaFile: string;
};

export function kitDataDir(): string {
  if (process.env.KIT_DATA_DIR) return process.env.KIT_DATA_DIR;
  const xdg = process.env.XDG_DATA_HOME;
  if (xdg) return join(xdg, "kit");
  return join(homedir(), ".local", "share", "kit");
}

export function sessionFsLayout(sessionId: string): SessionFsLayout {
  const sessionDir = join(kitDataDir(), "sessions", sessionId);
  return {
    sessionDir,
    homeDir: join(sessionDir, "home"),
    workdirDir: join(sessionDir, "workdir"),
    rootPathFile: join(sessionDir, "root-path"),
    metaFile: join(sessionDir, "meta.json"),
  };
}

async function prepareWorkdir(
  workdir: WorkdirSpec,
  layout: SessionFsLayout,
): Promise<string> {
  switch (workdir.kind) {
    case "host": {
      if (!existsSync(workdir.path)) {
        throw new Error(`host workdir does not exist: ${workdir.path}`);
      }
      return workdir.path;
    }
    case "persistent": {
      const workdirHostPath = join(kitDataDir(), "workdirs", workdir.name);
      mkdirSync(workdirHostPath, { recursive: true });
      return workdirHostPath;
    }
    case "clone": {
      mkdirSync(layout.workdirDir, { recursive: true });
      const args = ["clone", workdir.url, "."];
      if (workdir.ref) args.push("--branch", workdir.ref);
      const proc = Bun.spawn(["git", ...args], {
        cwd: layout.workdirDir,
        stdout: "pipe",
        stderr: "pipe",
      });
      const exit = await proc.exited;
      if (exit !== 0) {
        const stderr = await new Response(proc.stderr).text();
        throw new Error(`git clone failed: ${stderr.trim()}`);
      }
      return layout.workdirDir;
    }
  }
}

export async function prepareSessionFs(input: {
  sessionId: string;
  workdir: WorkdirSpec;
  rootStorePath: string;
  materializeStorePath: string;
}): Promise<{
  homeDir: string;
  workdirHostPath: string;
  rootStorePath: string;
}> {
  const layout = sessionFsLayout(input.sessionId);
  mkdirSync(layout.sessionDir, { recursive: true });
  mkdirSync(layout.homeDir, { recursive: true });

  cpSync(input.materializeStorePath, layout.homeDir, { recursive: true });
  writeFileSync(layout.rootPathFile, input.rootStorePath, "utf8");

  const workdirHostPath = await prepareWorkdir(input.workdir, layout);

  const fs = {
    homeDir: layout.homeDir,
    workdirHostPath,
    rootStorePath: input.rootStorePath,
  };

  writeFileSync(
    layout.metaFile,
    JSON.stringify(
      {
        sessionId: input.sessionId,
        workdir: input.workdir,
        ...fs,
      },
      null,
      2,
    ),
    "utf8",
  );

  return fs;
}
