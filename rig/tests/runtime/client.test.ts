import { describe, expect, test, afterAll, beforeEach, afterEach } from "bun:test";
import { existsSync, rmSync, readFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { generateDevCerts } from "../../../scripts/gen-dev-certs.ts";
import {
  RuntimeClient,
  runtimeFromEnv,
  runtimeConnectPath,
  defaultConfigDir,
} from "../../src/lib/runtime-client.ts";
import { serveRuntime, stopTestServe, ensureRuntimeEnv } from "../../src/lib/serve.ts";

describe("generateDevCerts", () => {
  const CERT_DIR = join(tmpdir(), `kit-certs-gen-${process.pid}`);
  afterAll(() => rmSync(CERT_DIR, { recursive: true, force: true }));

  test("writes cert and key pem files", async () => {
    rmSync(CERT_DIR, { recursive: true, force: true });
    const paths = await generateDevCerts(CERT_DIR);
    expect(existsSync(paths.cert)).toBe(true);
    expect(existsSync(paths.key)).toBe(true);
  });
});

describe("RuntimeClient", () => {
  test("builds authorized requests against a mock fetch", async () => {
    const calls: { url: string; auth?: string | null; method?: string; body?: unknown }[] = [];
    const original = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const headers = new Headers(init?.headers);
      calls.push({
        url,
        auth: headers.get("authorization"),
        method: init?.method,
        body: typeof init?.body === "string" ? JSON.parse(init.body) : init?.body,
      });
      return new Response(
        JSON.stringify({
          id: "abc",
          agent: "devops",
          backend: "nix",
          status: "running",
          attachUrl: "/v1/sessions/abc/attach",
          acpUrl: "/v1/sessions/abc/acp",
        }),
        { status: 201, headers: { "content-type": "application/json" } },
      );
    }) as typeof fetch;

    try {
      const client = new RuntimeClient({
        baseUrl: "https://runtime.example",
        token: "secret",
        insecureTls: true,
      });
      const s = await client.createSession({
        agent: "devops",
        name: "n1",
        work: { prompt: "hi" },
        workdir: { kind: "clone", url: "https://example.com/repo.git", ref: "main" },
      });
      expect(s.id).toBe("abc");
      expect(calls[0].url).toBe("https://runtime.example/v1/sessions");
      expect(calls[0].auth).toBe("Bearer secret");
      expect(calls[0].method).toBe("POST");
      expect(calls[0].body).toEqual({
        agent: "devops",
        name: "n1",
        work: { prompt: "hi" },
        workdir: { kind: "clone", url: "https://example.com/repo.git", ref: "main" },
      });
    } finally {
      globalThis.fetch = original;
    }
  });
});

describe("XDG config paths", () => {
  const prev = {
    xdg: process.env.XDG_CONFIG_HOME,
    kit: process.env.KIT_CONFIG_DIR,
    rig: process.env.RIG_CONFIG_DIR,
    connect: process.env.KIT_RUNTIME_CONNECT,
    rigConnect: process.env.RIG_RUNTIME_CONNECT,
  };
  const base = join(tmpdir(), `kit-xdg-${process.pid}`);

  beforeEach(() => {
    rmSync(base, { recursive: true, force: true });
    mkdirSync(base, { recursive: true });
    process.env.XDG_CONFIG_HOME = base;
    delete process.env.KIT_CONFIG_DIR;
    delete process.env.RIG_CONFIG_DIR;
    delete process.env.KIT_RUNTIME_CONNECT;
    delete process.env.RIG_RUNTIME_CONNECT;
  });

  afterEach(() => {
    rmSync(base, { recursive: true, force: true });
    if (prev.xdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = prev.xdg;
    if (prev.kit === undefined) delete process.env.KIT_CONFIG_DIR;
    else process.env.KIT_CONFIG_DIR = prev.kit;
    if (prev.rig === undefined) delete process.env.RIG_CONFIG_DIR;
    else process.env.RIG_CONFIG_DIR = prev.rig;
    if (prev.connect === undefined) delete process.env.KIT_RUNTIME_CONNECT;
    else process.env.KIT_RUNTIME_CONNECT = prev.connect;
    if (prev.rigConnect === undefined) delete process.env.RIG_RUNTIME_CONNECT;
    else process.env.RIG_RUNTIME_CONNECT = prev.rigConnect;
  });

  test("defaultConfigDir uses XDG_CONFIG_HOME/rig", () => {
    expect(defaultConfigDir()).toBe(join(base, "rig"));
    expect(runtimeConnectPath()).toBe(join(base, "rig", "runtime.json"));
  });

  test("runtimeFromEnv defaults when no config file", () => {
    delete process.env.KIT_RUNTIME_URL;
    delete process.env.RIG_RUNTIME_URL;
    delete process.env.KIT_RUNTIME_TOKEN;
    delete process.env.RIG_RUNTIME_TOKEN;
    delete process.env.KIT_RUNTIME_INSECURE_TLS;
    delete process.env.RIG_RUNTIME_INSECURE_TLS;
    const c = runtimeFromEnv();
    expect(c.token).toBe("dev");
    expect(c.insecureTls).toBe(true);
    expect(c.baseUrl).toBe("https://127.0.0.1:7443");
  });
});

describe("rig runtime start", () => {
  const CERT_DIR = join(tmpdir(), `kit-certs-${process.pid}`);
  const ROOT = join(import.meta.dir, "../../..");
  const XDG = join(tmpdir(), `kit-serve-xdg-${process.pid}`);
  const port = 19443 + (process.pid % 200);
  const prevXdg = process.env.XDG_CONFIG_HOME;
  const prevDataDir = process.env.KIT_DATA_DIR;
  const prevRigDataDir = process.env.RIG_DATA_DIR;

  beforeEach(async () => {
    if (existsSync(join(XDG, "data"))) {
      await Bun.spawn(["chmod", "-R", "u+w", join(XDG, "data")]).exited;
    }
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });
    process.env.XDG_CONFIG_HOME = XDG;
    process.env.KIT_DATA_DIR = join(XDG, "data");
    process.env.RIG_DATA_DIR = join(XDG, "data");
    delete process.env.KIT_CONFIG_DIR;
    delete process.env.RIG_CONFIG_DIR;
    delete process.env.KIT_RUNTIME_CONNECT;
    delete process.env.RIG_RUNTIME_CONNECT;
  });

  afterAll(async () => {
    stopTestServe();
    if (existsSync(join(XDG, "data"))) {
      await Bun.spawn(["chmod", "-R", "u+w", join(XDG, "data")]).exited;
    }
    rmSync(CERT_DIR, { recursive: true, force: true });
    rmSync(XDG, { recursive: true, force: true });
    if (prevXdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = prevXdg;
    if (prevDataDir === undefined) delete process.env.KIT_DATA_DIR;
    else process.env.KIT_DATA_DIR = prevDataDir;
    if (prevRigDataDir === undefined) delete process.env.RIG_DATA_DIR;
    else process.env.RIG_DATA_DIR = prevRigDataDir;
  });

  test("writes XDG runtime.json and accepts sessions without client env", async () => {
    delete process.env.KIT_TLS_CERT;
    delete process.env.RIG_TLS_CERT;
    delete process.env.KIT_TLS_KEY;
    delete process.env.RIG_TLS_KEY;
    delete process.env.KIT_RUNTIME_TOKEN;
    delete process.env.RIG_RUNTIME_TOKEN;
    delete process.env.KIT_RUNTIME_URL;
    delete process.env.RIG_RUNTIME_URL;
    delete process.env.KIT_RUNTIME_INSECURE_TLS;
    delete process.env.RIG_RUNTIME_INSECURE_TLS;

    await serveRuntime({
      root: ROOT,
      port,
      token: "serve-test-token",
      replace: false,
      certDir: CERT_DIR,
    });

    const connectPath = join(XDG, "rig", "runtime.json");
    expect(runtimeConnectPath()).toBe(connectPath);
    expect(existsSync(connectPath)).toBe(true);
    const connect = JSON.parse(readFileSync(connectPath, "utf8")) as {
      url: string;
      token: string;
      insecureTls: boolean;
    };
    expect(connect.url).toBe(`https://127.0.0.1:${port}`);
    expect(connect.token).toBe("serve-test-token");
    expect(connect.insecureTls).toBe(true);

    const client = runtimeFromEnv();
    expect(client.token).toBe("serve-test-token");
    expect(client.insecureTls).toBe(true);
    expect(client.baseUrl).toBe(`https://127.0.0.1:${port}`);

    const sessions = await client.list();
    expect(Array.isArray(sessions)).toBe(true);

    const created = await client.createSession({
      agent: "deepwriter",
      name: `dx-${process.pid}`,
      work: { prompt: "hi" },
    });
    expect(created.name).toBe(`dx-${process.pid}`);
  }, 20000);

  test("ensureRuntimeEnv defaults token to dev", async () => {
    delete process.env.KIT_RUNTIME_TOKEN;
    delete process.env.RIG_RUNTIME_TOKEN;
    const { token, connect, connectPath } = await ensureRuntimeEnv({
      root: ROOT,
      port: port + 1,
      certDir: CERT_DIR,
    });
    expect(token).toBe("dev");
    expect(connect.token).toBe("dev");
    expect(connectPath).toBe(join(XDG, "rig", "runtime.json"));
  });
});

describe("ensureRuntimeBackground", () => {
  const CERT_DIR = join(tmpdir(), `kit-bg-certs-${process.pid}`);
  const ROOT = join(import.meta.dir, "../../..");
  const XDG = join(tmpdir(), `kit-bg-xdg-${process.pid}`);
  let port = 0;
  const prevXdg = process.env.XDG_CONFIG_HOME;

  beforeEach(() => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });
    process.env.XDG_CONFIG_HOME = XDG;
    delete process.env.KIT_CONFIG_DIR;
    delete process.env.RIG_CONFIG_DIR;
    delete process.env.KIT_RUNTIME_CONNECT;
    delete process.env.RIG_RUNTIME_CONNECT;
    delete process.env.KIT_RUNTIME_URL;
    delete process.env.RIG_RUNTIME_URL;
    delete process.env.KIT_RUNTIME_TOKEN;
    delete process.env.RIG_RUNTIME_TOKEN;
    delete process.env.KIT_RUNTIME_PORT;
    delete process.env.RIG_RUNTIME_PORT;
    const server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      fetch() {
        return new Response("ok");
      },
    });
    port = server.port;
    server.stop(true);
  });

  afterAll(() => {
    // Best-effort cleanup of background runtime started by the test
    try {
      const pidFile = join(XDG, "rig", "runtime.pid");
      if (existsSync(pidFile)) {
        const pid = Number(readFileSync(pidFile, "utf8").trim());
        if (pid > 0) process.kill(pid);
      }
    } catch {
      /* ignore */
    }
    rmSync(CERT_DIR, { recursive: true, force: true });
    rmSync(XDG, { recursive: true, force: true });
    if (prevXdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = prevXdg;
  });

  test("starts background runtime when none is up", async () => {
    const { ensureRuntimeBackground } = await import("../../src/lib/serve.ts");
    process.env.KIT_RUNTIME_PORT = String(port);
    const r = await ensureRuntimeBackground({
      root: ROOT,
      port,
      certDir: CERT_DIR,
    });
    expect(r.started).toBe(true);
    expect(r.url).toBe(`https://127.0.0.1:${port}`);
    expect(existsSync(join(XDG, "rig", "runtime.json"))).toBe(true);
    expect(existsSync(join(XDG, "rig", "runtime.pid"))).toBe(true);

    const again = await ensureRuntimeBackground({ root: ROOT, port, certDir: CERT_DIR });
    expect(again.started).toBe(false);

    const client = runtimeFromEnv();
    const sessions = await client.list();
    expect(Array.isArray(sessions)).toBe(true);
  }, 20000);
});
