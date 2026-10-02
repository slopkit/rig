import {
  chmodSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

import { workdirSpecSchema, type WorkdirSpec } from "./schemas.ts";
import { runtimeLog } from "./log.ts";
import { nixStoreSource } from "./bwrap.ts";

export type { WorkdirSpec };

export function parseWorkdirSpec(value: unknown): WorkdirSpec | undefined {
  const result = workdirSpecSchema.safeParse(value);
  return result.success ? result.data : undefined;
}

export type SessionFsLayout = {
  sessionDir: string;
  homeDir: string;
  workdirDir: string;
  rootPathFile: string;
  metaFile: string;
};

/** Session data dir (`$RIG_DATA_DIR` / `$KIT_DATA_DIR`, else `$XDG_DATA_HOME/rig`). */
export function kitDataDir(): string {
  const override = process.env.RIG_DATA_DIR || process.env.KIT_DATA_DIR;
  if (override) return override;
  const xdg = process.env.XDG_DATA_HOME;
  if (xdg) return join(xdg, "rig");
  return join(homedir(), ".local", "share", "rig");
}

export const rigDataDir = kitDataDir;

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
/** Map a `/nix/store/…` path onto the dest store that holds this session root. */
export function resolveCopiedStorePath(
  rootStorePath: string,
  storePath: string,
): string {
  if (!storePath.startsWith("/nix/store/")) return storePath;
  return join(nixStoreSource(rootStorePath), storePath.slice("/nix/store/".length));
}

function assertSafeCopyDest(dest: string): void {
  if (!dest || dest.startsWith("/") || dest.split("/").includes("..")) {
    throw new Error(`copies.json: invalid dest ${dest}`);
  }
}

/** Replace `copies.json` dests with a writable reflink (or full copy) from the dest store. */
export async function applyHomeCopies(
  homeDir: string,
  rootStorePath: string,
): Promise<void> {
  const manifest = join(homeDir, "copies.json");
  if (!existsSync(manifest)) return;
  let parsed: unknown;
  try {
    parsed = JSON.parse(readFileSync(manifest, "utf8"));
  } catch {
    throw new Error("copies.json: invalid JSON");
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("copies.json: expected an object");
  }
  const entries = parsed as Record<string, unknown>;
  for (const [dest, storePath] of Object.entries(entries)) {
    if (typeof storePath !== "string" || storePath.length === 0) {
      throw new Error(`copies.json: invalid source for ${dest}`);
    }
    assertSafeCopyDest(dest);
    const src = resolveCopiedStorePath(rootStorePath, storePath);
    if (!existsSync(src)) {
      throw new Error(`copies.json: missing ${src}`);
    }
    const destPath = join(homeDir, dest);
    mkdirSync(dirname(destPath), { recursive: true });
    rmSync(destPath, { recursive: true, force: true });
    const proc = Bun.spawn(["cp", "--reflink=auto", "-a", "--", src, destPath], {
      stdout: "ignore",
      stderr: "pipe",
    });
    const code = await proc.exited;
    if (code !== 0) {
      const stderr = await new Response(proc.stderr).text();
      throw new Error(`cp copies ${dest}: ${stderr.trim()}`);
    }
  }
}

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

/** Git env for private clones: Basic auth header, never a token on argv. */
export function cloneGitEnv(
  token: string | undefined,
  host: string | undefined,
  env: NodeJS.ProcessEnv = process.env,
): NodeJS.ProcessEnv {
  if (!token) return { ...env };
  const gitlabHost = host || env.GITLAB_HOST || "gitlab.techtailors.net";
  // GitLab git-over-HTTP wants Basic auth (oauth2:<token>). A PRIVATE-TOKEN
  // extraHeader is for the REST API only — git ignores it and prompts for a
  // username, which fails non-interactively ("No such device or address").
  const basic = Buffer.from(`oauth2:${token}`, "utf8").toString("base64");
  return {
    ...env,
    GIT_CONFIG_COUNT: "1",
    GIT_CONFIG_KEY_0: `http.https://${gitlabHost}/.extraHeader`,
    GIT_CONFIG_VALUE_0: `Authorization: Basic ${basic}`,
  };
}

async function prepareWorkdir(
  workdir: WorkdirSpec,
  layout: SessionFsLayout,
  clone?: { token?: string; host?: string },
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
      const args = ["clone", "--depth", "1"];
      if (workdir.ref) args.push("--branch", workdir.ref);
      args.push("--", workdir.url, ".");
      runtimeLog(
        `git clone start url=${workdir.url} ref=${workdir.ref ?? "(default)"} ` +
          `token=${clone?.token ? "set" : "missing"} host=${clone?.host ?? "(default)"}`,
      );
      const started = Date.now();
      const proc = Bun.spawn(["git", ...args], {
        cwd: layout.workdirDir,
        env: cloneGitEnv(clone?.token, clone?.host),
        stdout: "pipe",
        stderr: "pipe",
      });
      const exit = await proc.exited;
      if (exit !== 0) {
        const stderr = await new Response(proc.stderr).text();
        runtimeLog(
          `git clone failed ms=${Date.now() - started} stderr=${stderr.trim().slice(0, 500)}`,
        );
        throw new Error(`git clone failed: ${stderr.trim()}`);
      }
      runtimeLog(`git clone ok ms=${Date.now() - started} path=${layout.workdirDir}`);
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
  cloneToken?: string;
  gitlabHost?: string;
}): Promise<{
  homeDir: string;
  workdirHostPath: string;
  rootStorePath: string;
}> {
  const layout = sessionFsLayout(input.sessionId);
  mkdirSync(layout.sessionDir, { recursive: true });
  mkdirSync(layout.homeDir, { recursive: true });

  const workdirHostPathP = prepareWorkdir(input.workdir, layout, {
    token: input.cloneToken,
    host: input.gitlabHost,
  });
  cpSync(input.materializeStorePath, layout.homeDir, { recursive: true });
  // Store trees are read-only; make the copied home writable before replacing
  // copies.json symlinks (rmSync needs write on the parent dir), then again
  // because cp -a restores read-only perms on the reflinked trees.
  makeWritable(layout.homeDir);
  await applyHomeCopies(layout.homeDir, input.rootStorePath);
  makeWritable(layout.homeDir);
  writeFileSync(layout.rootPathFile, input.rootStorePath, "utf8");
  const workdirHostPath = await workdirHostPathP;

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
