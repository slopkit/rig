/**
 * Start kit runtime (Elysia supervisor) as a child process.
 * Ensures TLS certs exist unless KIT_TLS_* already set.
 */
import { join } from "node:path";
import { generateDevCerts, defaultCertDir } from "../../../scripts/gen-dev-certs.ts";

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
}> {
  const port = opts.port ?? Number(process.env.KIT_RUNTIME_PORT || "7443");
  let token = opts.token ?? process.env.KIT_RUNTIME_TOKEN;
  if (!token) {
    token = crypto.randomUUID().replace(/-/g, "");
    console.log(`kit serve: generated KIT_RUNTIME_TOKEN=${token}`);
  }

  let cert = process.env.KIT_TLS_CERT;
  let key = process.env.KIT_TLS_KEY;
  if (!cert || !key) {
    const paths = await generateDevCerts(opts.certDir ?? defaultCertDir(opts.root));
    cert = paths.cert;
    key = paths.key;
  }

  return {
    port,
    token,
    cert,
    key,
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
  const { env, port, cert } = await ensureRuntimeEnv(opts);
  const serverEntry = join(opts.root, "runtime", "src", "server.ts");

  console.log(`kit serve → https://127.0.0.1:${port}`);
  console.log(`  cert: ${cert}`);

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
