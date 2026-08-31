/**
 * Start kit runtime (Elysia supervisor) as a child process.
 * Ensures TLS certs exist unless KIT_TLS_* already set.
 * Writes `$XDG_CONFIG_HOME/kit/runtime.json` so clients need no env vars.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { generateDevCerts, defaultCertDir } from "../../../scripts/gen-dev-certs.ts";
import { runtimeConnectPath, type RuntimeConnectFile } from "./runtime-client.ts";

export type ServeOptions = {
  root: string;
  port?: number;
  token?: string;
  /** When false, spawn and wait for /healthz (for tests). Default true = foreground. */
  replace?: boolean;
  certDir?: string;
};

let testProc: ReturnType<typeof Bun.spawn> | undefined;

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

export async function serveRuntime(opts: ServeOptions): Promise<void> {
  const { env, port, cert, token, connect, connectPath } = await ensureRuntimeEnv(opts);
  const serverEntry = join(opts.root, "runtime", "src", "server.ts");

  console.log(`kit serve → ${connect.url}`);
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
    const code = await proc.exited;
    process.exit(code);
  }

  testProc = proc;
  const deadline = Date.now() + 8000;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`https://127.0.0.1:${port}/healthz`, {
        // @ts-expect-error Bun tls
        tls: { rejectUnauthorized: false },
      });
      if (res.ok) return;
    } catch {
      await Bun.sleep(50);
    }
  }
  proc.kill();
  testProc = undefined;
  throw new Error("kit serve: runtime did not become healthy");
}

export function stopTestServe(): void {
  testProc?.kill();
  testProc = undefined;
}
