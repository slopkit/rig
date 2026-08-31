import {
  chmodSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

export type WorkdirSpec =
  | { kind: "host"; path: string }
  | { kind: "clone"; url: string; ref?: string }
  | { kind: "persistent"; name: string };

export function parseWorkdirSpec(value: unknown): WorkdirSpec | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const candidate = value as Record<string, unknown>;
  const keys = Object.keys(candidate);

  switch (candidate.kind) {
    case "host":
      return keys.length === 2 &&
        keys.every((key) => key === "kind" || key === "path") &&
        typeof candidate.path === "string"
        ? { kind: "host", path: candidate.path }
        : undefined;
    case "clone":
      return (keys.length === 2 || keys.length === 3) &&
        keys.every((key) => key === "kind" || key === "url" || key === "ref") &&
        typeof candidate.url === "string" &&
        (candidate.ref === undefined || typeof candidate.ref === "string")
        ? {
            kind: "clone",
            url: candidate.url,
            ...(candidate.ref === undefined ? {} : { ref: candidate.ref }),
          }
        : undefined;
    case "persistent":
      return keys.length === 2 &&
        keys.every((key) => key === "kind" || key === "name") &&
        typeof candidate.name === "string"
        ? { kind: "persistent", name: candidate.name }
        : undefined;
    default:
      return undefined;
  }
}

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

/**
 * Nix store trees are copied in read-only (0444/0555); the session home is the
 * agent's writable `$HOME`, so restore owner write on every copied entry.
 */
function makeWritable(path: string): void {
  const stats = lstatSync(path);
  if (stats.isSymbolicLink()) return;

  chmodSync(path, stats.mode | 0o200);
  if (!stats.isDirectory()) return;

  for (const entry of readdirSync(path)) makeWritable(join(path, entry));
}

const CLONE_URL_SCHEMES = new Set([
  "http",
  "https",
  "ssh",
  "git",
  "git+ssh",
  "file",
]);

/** `[user@]host:path` — git's scp-like remote syntax, which has no scheme. */
const SCP_LIKE_URL = /^[A-Za-z0-9._~-]+(@[A-Za-z0-9._-]+)?:(?!\/\/)[^\s]+$/;

/**
 * A clone URL reaches `git` as argv, so anything git could read as an option
 * (`--upload-pack=…`, `--config=…`) is remote command execution on the host.
 * Callers must also pass `--` before positionals; this only vets the value.
 */
export function assertSafeCloneUrl(url: string): void {
  if (url.startsWith("-")) {
    throw new Error(`refusing clone url that looks like an option: ${url}`);
  }
  if (url.length === 0 || /\s/.test(url)) {
    throw new Error(`invalid clone url: ${JSON.stringify(url)}`);
  }

  const schemeMatch = /^([A-Za-z][A-Za-z0-9+.-]*):\/\//.exec(url);
  if (schemeMatch) {
    const scheme = schemeMatch[1]!.toLowerCase();
    if (!CLONE_URL_SCHEMES.has(scheme)) {
      throw new Error(
        `unsupported clone url scheme '${scheme}' ` +
          `(allowed: ${[...CLONE_URL_SCHEMES].join(", ")})`,
      );
    }
    return;
  }

  if (!SCP_LIKE_URL.test(url)) {
    throw new Error(
      `unsupported clone url '${url}' ` +
        `(expected ${[...CLONE_URL_SCHEMES].join("://, ")}:// or [user@]host:path)`,
    );
  }
}

/** Refs also become argv, and `--branch` is not the only way git reads them. */
export function assertSafeCloneRef(ref: string): void {
  if (ref.startsWith("-")) {
    throw new Error(`refusing clone ref that looks like an option: ${ref}`);
  }
  if (ref.length === 0 || /\s/.test(ref)) {
    throw new Error(`invalid clone ref: ${JSON.stringify(ref)}`);
  }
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
      assertSafeCloneUrl(workdir.url);
      if (workdir.ref !== undefined) assertSafeCloneRef(workdir.ref);

      mkdirSync(layout.workdirDir, { recursive: true });
      const args = ["clone"];
      if (workdir.ref) args.push("--branch", workdir.ref);
      args.push("--", workdir.url, ".");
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
    default:
      throw new Error("invalid workdir");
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
  makeWritable(layout.homeDir);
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
