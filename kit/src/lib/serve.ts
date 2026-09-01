/**
 * Start kit runtime (Elysia supervisor) as a child process.
 * Ensures TLS certs exist unless KIT_TLS_* already set.
 * Writes `$XDG_CONFIG_HOME/kit/runtime.json` so clients need no env vars.
 */
import {
  existsSync,
  mkdirSync,
  writeFileSync,
  openSync,
  closeSync,
  readFileSync,
  unlinkSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { generateDevCerts, defaultCertDir } from "../../../scripts/gen-dev-certs.ts";
import {
  defaultConfigDir,
  runtimeConnectPath,
  runtimeFromEnv,
  type RuntimeConnectFile,
} from "./runtime-client.ts";

/** Capabilities the current kit CLI expects from a local background runtime. */
const REQUIRED_CAPABILITIES = ["session-fs"] as const;

export type ServeOptions = {
  root: string;
  port?: number;
  token?: string;
  /** When false, spawn and wait for /healthz (for tests). Default true = foreground. */
  replace?: boolean;
  certDir?: string;
};

let testProc: ReturnType<typeof Bun.spawn> | undefined;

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
  const port = opts.port ?? Number(process.env.KIT_RUNTIME_PORT || "7443");
  // Stable local default — clients use the same fallback (no token copying).
  const token = opts.token ?? process.env.KIT_RUNTIME_TOKEN ?? "dev";

  let cert = process.env.KIT_TLS_CERT;
  let key = process.env.KIT_TLS_KEY;
  if (!cert || !key) {
    const paths = await generateDevCerts(opts.certDir ?? defaultCertDir(opts.root));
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
  writeFileSync(connectPath, `${JSON.stringify(connect, null, 2)}\n`, { mode: 0o600 });

  return {
    port,
    token,
    cert,
    key,
    connect,
    connectPath,
    env: {
      ...process.env,
      KIT_TLS_CERT: cert,
      KIT_TLS_KEY: key,
      KIT_RUNTIME_TOKEN: token,
      KIT_RUNTIME_PORT: String(port),
    },
  };
}

type HealthPayload = {
  ok?: boolean;
  capabilities?: string[];
};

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

async function probeHealth(url: string, insecureTls: boolean): Promise<boolean> {
  return (await fetchHealth(url, insecureTls)) !== null;
}

function hasRequiredCapabilities(health: HealthPayload | null): boolean {
  if (!health) return false;
  const caps = health.capabilities ?? [];
  return REQUIRED_CAPABILITIES.every((c) => caps.includes(c));
}

/** Best-effort stop of a local background runtime (pid file). */
export function stopBackgroundRuntime(): void {
  const pidPath = runtimePidPath();
  if (!existsSync(pidPath)) return;
  try {
    const pid = Number(readFileSync(pidPath, "utf8").trim());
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

async function waitHealthy(
  url: string,
  insecureTls: boolean,
  timeoutMs = 10000,
): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await probeHealth(url, insecureTls)) return true;
    await Bun.sleep(50);
  }
  return false;
}

async function waitUnhealthy(
  url: string,
  insecureTls: boolean,
  timeoutMs = 5000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!(await probeHealth(url, insecureTls))) return;
    await Bun.sleep(50);
  }
}

/**
 * Stop the local background runtime (if any) and start a fresh one.
 */
export async function restartRuntimeBackground(opts: {
  root: string;
  port?: number;
  token?: string;
  certDir?: string;
}): Promise<{ url: string; connectPath: string }> {
  const existing = runtimeFromEnv();
  stopBackgroundRuntime();
  await waitUnhealthy(existing.baseUrl, existing.insecureTls);
  // If something else still holds the port (foreground serve), surface a clear error after start fails.
  const r = await ensureRuntimeBackground(opts);
  return { url: r.url, connectPath: r.connectPath };
}

/**
 * Ensure a local runtime is reachable. If not, start one in the background
 * (detached), write XDG config + pid/log, and wait until /healthz is OK.
 */
export async function ensureRuntimeBackground(opts: {
  root: string;
  port?: number;
  token?: string;
  certDir?: string;
}): Promise<{ started: boolean; url: string; connectPath: string }> {
  const existing = runtimeFromEnv();
  const existingHealth = await fetchHealth(existing.baseUrl, existing.insecureTls);
  if (existingHealth && hasRequiredCapabilities(existingHealth)) {
    return { started: false, url: existing.baseUrl, connectPath: runtimeConnectPath() };
  }
  if (existingHealth && !hasRequiredCapabilities(existingHealth)) {
    console.error(
      "kit: background runtime is missing session-fs support — restarting it",
    );
    stopBackgroundRuntime();
    // Give the old listener a moment to release the port.
    await Bun.sleep(200);
  }

  const { env, port, token, connect, connectPath } = await ensureRuntimeEnv({
    root: opts.root,
    port: opts.port,
    token: opts.token,
    certDir: opts.certDir,
  });

  // Re-check after writing config (another process may have won the race).
  const raced = await fetchHealth(connect.url, true);
  if (raced && hasRequiredCapabilities(raced)) {
    return { started: false, url: connect.url, connectPath };
  }
  if (raced && !hasRequiredCapabilities(raced)) {
    console.error(
      "kit: runtime on port is stale (no session-fs) — stop it and retry " +
        `(pid file: ${runtimePidPath()})`,
    );
    stopBackgroundRuntime();
    await Bun.sleep(200);
  }

  const serverEntry = join(opts.root, "runtime", "src", "server.ts");
  mkdirSync(defaultConfigDir(), { recursive: true, mode: 0o700 });
  const logPath = runtimeLogPath();
  const pidPath = runtimePidPath();
  const logFd = openSync(logPath, "a");

  const proc = Bun.spawn(["bun", "run", serverEntry], {
    cwd: opts.root,
    env,
    stdin: "ignore",
    stdout: logFd,
    stderr: logFd,
  });
  closeSync(logFd);
  writeFileSync(pidPath, `${proc.pid}\n`, { mode: 0o600 });
  proc.unref();

  console.error(`kit: starting runtime in background → ${connect.url}`);
  console.error(`  pid ${proc.pid}  log ${logPath}  config ${connectPath}`);

  const ok = await waitHealthy(connect.url, true, 12000);
  if (!ok) {
    try {
      proc.kill();
    } catch {
      /* ignore */
    }
    throw new Error(
      `kit: background runtime did not become healthy (see ${logPath})`,
    );
  }

  return { started: true, url: connect.url, connectPath };
}

export async function serveRuntime(opts: ServeOptions): Promise<void> {
  const { env, port, cert, token, connect, connectPath } = await ensureRuntimeEnv(opts);
  const serverEntry = join(opts.root, "runtime", "src", "server.ts");

  console.log(`kit runtime start → ${connect.url}`);
  console.log(`  cert: ${cert}`);
  console.log(`  token: ${token}`);
  console.log(`  config: ${connectPath}`);
  console.log(`  clients: bun run kit -- sessions list   # no env needed`);

  const proc = Bun.spawn(["bun", "run", serverEntry], {
    cwd: opts.root,
    env,
    stdin: opts.replace === false ? "ignore" : "inherit",
    stdout: opts.replace === false ? "pipe" : "inherit",
    stderr: opts.replace === false ? "pipe" : "inherit",
  });

  if (opts.replace !== false) {
    writeFileSync(runtimePidPath(), `${proc.pid}\n`, { mode: 0o600 });
    const code = await proc.exited;
    process.exit(code);
  }

  testProc = proc;
  const ok = await waitHealthy(`https://127.0.0.1:${port}`, true, 8000);
  if (!ok) {
    proc.kill();
    testProc = undefined;
    throw new Error("kit runtime start: runtime did not become healthy");
  }
}

export function stopTestServe(): void {
  testProc?.kill();
  testProc = undefined;
}
