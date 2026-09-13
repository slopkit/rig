/**
 * Start the rig runtime (Elysia HTTPS server) as a child process.
 * Ensures TLS certs exist unless RIG_TLS_* / KIT_TLS_* already set.
 * Writes `$XDG_CONFIG_HOME/rig/runtime.json` so clients need no env vars.
 */
import { mkdirSync, openSync, closeSync, unlinkSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import waitOn from "wait-on";
import { envFirst } from "./env.ts";
import { generateDevCerts } from "../../../scripts/gen-dev-certs.ts";
import {
  defaultConfigDir,
  runtimeConnectPath,
  runtimeFromEnv,
  type RuntimeConnectFile,
} from "./runtime-client.ts";
import { defaultCertDir } from "./xdg.ts";
import { RUNTIME_VERSION } from "../../../runtime/src/version.ts";

export type ServeOptions = {
  root: string;
  port?: number;
  token?: string;
  /** When false, spawn and wait for /healthz (for tests). Default true = foreground. */
  replace?: boolean;
  certDir?: string;
};

let testProc: ReturnType<typeof Bun.spawn> | undefined;

/** argv used to re-exec this CLI (compiled binary or `bun run index.ts`). */
export function thisCli(
  argv = process.argv,
  execPath = process.execPath,
  env: NodeJS.ProcessEnv = process.env,
): string[] {
  const entry = argv[1];
  if (entry && /\.(ts|js|tsx|mjs|cjs)$/.test(entry)) {
    return [execPath, entry];
  }
  // install.sh wraps the FHS ELF on NixOS; re-exec must go through that script,
  // not process.execPath (the unpatched .fhs binary).
  const wrap = env.RIG_CLI_WRAPPER;
  if (wrap) {
    return [wrap];
  }
  return [execPath];
}

/** Child process that listens as the local runtime. */
export function runtimeServerCommand(
  root: string,
  opts: { exec?: string[]; serverExists?: boolean } = {},
): { cmd: string[]; cwd: string } {
  const serverEntry = join(root, "runtime", "src", "server.ts");
  const exists = opts.serverExists ?? existsSync(serverEntry);
  if (exists) {
    return { cmd: ["bun", "run", serverEntry], cwd: root };
  }
  return {
    cmd: [...(opts.exec ?? thisCli()), "runtime", "__listen"],
    cwd: root === "/" ? process.cwd() : root,
  };
}

export function runtimePidPath(): string {
  return join(defaultConfigDir(), "runtime.pid");
}

export function runtimeLogPath(): string {
  return join(defaultConfigDir(), "runtime.log");
}

export async function ensureRuntimeEnv(opts: ServeOptions): Promise<{
  env: NodeJS.ProcessEnv;
  port: number;
  token: string;
  cert: string;
  key: string;
  connect: RuntimeConnectFile;
  connectPath: string;
}> {
  const port = opts.port ?? Number(envFirst("RIG_RUNTIME_PORT", "KIT_RUNTIME_PORT") || "7443");
  // Stable local default — clients use the same fallback (no token copying).
  const token = opts.token ?? envFirst("RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN") ?? "dev";

  let cert = envFirst("RIG_TLS_CERT", "KIT_TLS_CERT");
  let key = envFirst("RIG_TLS_KEY", "KIT_TLS_KEY");
  if (!cert || !key) {
    const paths = await generateDevCerts(opts.certDir ?? defaultCertDir());
    cert = paths.cert;
    key = paths.key;
  }

  const connect: RuntimeConnectFile = {
    url: `https://127.0.0.1:${port}`,
    token,
    insecureTls: true,
    port,
  };

  const connectPath = runtimeConnectPath();
  mkdirSync(dirname(connectPath), { recursive: true, mode: 0o700 });
  await Bun.write(connectPath, `${JSON.stringify(connect, null, 2)}\n`);

  return {
    port,
    token,
    cert,
    key,
    connect,
    connectPath,
    env: {
      ...process.env,
      RIG_TLS_CERT: cert,
      RIG_TLS_KEY: key,
      RIG_RUNTIME_TOKEN: token,
      RIG_RUNTIME_PORT: String(port),
      KIT_TLS_CERT: cert,
      KIT_TLS_KEY: key,
      KIT_RUNTIME_TOKEN: token,
      KIT_RUNTIME_PORT: String(port),
    },
  };
}

type HealthPayload = {
  ok?: boolean;
  version?: string;
};

/** True when /healthz reports this checkout's runtime version. */
export function runtimeMatchesCli(health: HealthPayload | null): boolean {
  return health?.version === RUNTIME_VERSION;
}

async function fetchHealth(
  url: string,
  insecureTls: boolean,
): Promise<HealthPayload | null> {
  try {
    const res = await fetch(`${url.replace(/\/$/, "")}/healthz`, {
      // @ts-expect-error Bun tls
      tls: insecureTls ? { rejectUnauthorized: false } : undefined,
    });
    if (!res.ok) return null;
    try {
      return (await res.json()) as HealthPayload;
    } catch {
      return { ok: true };
    }
  } catch {
    return null;
  }
}

async function waitHealthy(
  url: string,
  insecureTls: boolean,
  timeoutMs = 10000,
): Promise<boolean> {
  const healthUrl = `${url.replace(/\/$/, "")}/healthz`;
  try {
    await waitOn({
      resources: [healthUrl],
      timeout: timeoutMs,
      interval: 50,
      strictSSL: !insecureTls,
    });
  } catch {
    return false;
  }
  const health = await fetchHealth(url, insecureTls);
  return runtimeMatchesCli(health);
}

async function waitUnhealthy(
  url: string,
  insecureTls: boolean,
  timeoutMs = 5000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const health = await fetchHealth(url, insecureTls);
    if (!health) return;
    await Bun.sleep(50);
  }
}

export async function stopBackgroundRuntime(): Promise<void> {
  const pidPath = runtimePidPath();
  const file = Bun.file(pidPath);
  if (!(await file.exists())) return;
  try {
    const pid = Number((await file.text()).trim());
    if (pid > 0) {
      try {
        process.kill(pid);
      } catch {
        /* already dead */
      }
    }
  } finally {
    try {
      unlinkSync(pidPath);
    } catch {
      /* */
    }
  }
}

export async function restartRuntimeBackground(opts: {
  root: string;
  port?: number;
  token?: string;
  certDir?: string;
}): Promise<{ url: string; connectPath: string }> {
  const existing = runtimeFromEnv();
  await stopBackgroundRuntime();
  await waitUnhealthy(existing.baseUrl, existing.insecureTls);
  const r = await ensureRuntimeBackground(opts);
  return { url: r.url, connectPath: r.connectPath };
}

export async function ensureRuntimeBackground(opts: {
  root: string;
  port?: number;
  token?: string;
  certDir?: string;
}): Promise<{ started: boolean; url: string; connectPath: string }> {
  const existing = runtimeFromEnv();
  const probeUrl = opts.port ? `https://127.0.0.1:${opts.port}` : existing.baseUrl;
  const existingHealth = await fetchHealth(probeUrl, existing.insecureTls);
  if (existingHealth && runtimeMatchesCli(existingHealth)) {
    return { started: false, url: probeUrl, connectPath: runtimeConnectPath() };
  }
  if (existingHealth && !runtimeMatchesCli(existingHealth)) {
    console.error(
      `rig: background runtime version ${existingHealth.version ?? "(none)"} ` +
        `≠ ${RUNTIME_VERSION} — restarting it`,
    );
    await stopBackgroundRuntime();
    await Bun.sleep(200);
  }

  const { env, connect, connectPath } = await ensureRuntimeEnv({
    root: opts.root,
    port: opts.port,
    token: opts.token,
    certDir: opts.certDir,
  });

  const raced = await fetchHealth(connect.url, true);
  if (raced && runtimeMatchesCli(raced)) {
    return { started: false, url: connect.url, connectPath };
  }
  if (raced && !runtimeMatchesCli(raced)) {
    console.error(
      `rig: runtime on port is stale (version ${raced.version ?? "(none)"}, ` +
        `want ${RUNTIME_VERSION}) — stop it and retry (pid file: ${runtimePidPath()})`,
    );
    await stopBackgroundRuntime();
    await Bun.sleep(200);
  }

  const child = runtimeServerCommand(opts.root);
  mkdirSync(defaultConfigDir(), { recursive: true, mode: 0o700 });
  const logPath = runtimeLogPath();
  const pidPath = runtimePidPath();
  const logFd = openSync(logPath, "a");

  const proc = Bun.spawn(child.cmd, {
    cwd: child.cwd,
    env,
    stdin: "ignore",
    stdout: logFd,
    stderr: logFd,
  });
  closeSync(logFd);
  await Bun.write(pidPath, `${proc.pid}\n`);
  proc.unref();

  console.error(`rig: starting runtime in background → ${connect.url}`);
  console.error(`  pid ${proc.pid}  log ${logPath}  config ${connectPath}`);

  const ok = await waitHealthy(connect.url, true, 12000);
  if (!ok) {
    try {
      proc.kill();
    } catch {
      /* ignore */
    }
    throw new Error(
      `rig: background runtime did not become healthy (see ${logPath})`,
    );
  }

  return { started: true, url: connect.url, connectPath };
}

export async function serveRuntime(opts: ServeOptions): Promise<void> {
  const { env, port, cert, token, connect, connectPath } = await ensureRuntimeEnv(opts);
  const child = runtimeServerCommand(opts.root);

  console.log(`rig runtime start → ${connect.url}`);
  console.log(`  cert: ${cert}`);
  console.log(`  token: ${token}`);
  console.log(`  config: ${connectPath}`);
  console.log(`  clients: bun run rig -- session list   # no env needed`);

  const proc = Bun.spawn(child.cmd, {
    cwd: child.cwd,
    env,
    stdin: opts.replace === false ? "ignore" : "inherit",
    stdout: opts.replace === false ? "pipe" : "inherit",
    stderr: opts.replace === false ? "pipe" : "inherit",
  });

  if (opts.replace !== false) {
    await Bun.write(runtimePidPath(), `${proc.pid}\n`);
    const code = await proc.exited;
    process.exit(code);
  }

  testProc = proc;
  const ok = await waitHealthy(`https://127.0.0.1:${port}`, true, 8000);
  if (!ok) {
    proc.kill();
    testProc = undefined;
    throw new Error("rig runtime start: runtime did not become healthy");
  }
}

export function stopTestServe(): void {
  testProc?.kill();
  testProc = undefined;
}
