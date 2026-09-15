import { describe, expect, test } from "bun:test";
import { chmodSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { $ } from "bun";
import { createRuntimeApp } from "../src/app.ts";
import type { Backend } from "../src/backends/types.ts";
import { SessionStore } from "../src/sessions.ts";

const DIR = join(tmpdir(), `kit-attach-ws-${process.pid}`);
const CERT = join(DIR, "cert.pem");
const KEY = join(DIR, "key.pem");
const TOKEN = "attach-ws-token";
const PORT = 18443 + (process.pid % 500);

describe("shell websocket", () => {
  test("enters the session filesystem for a nix session over wss", async () => {
    mkdirSync(DIR, { recursive: true });
    const homeDir = join(DIR, "home");
    const workdirHostPath = join(DIR, "workdir");
    const binDir = join(DIR, "bin");
    mkdirSync(homeDir, { recursive: true });
    mkdirSync(workdirHostPath, { recursive: true });
    mkdirSync(binDir, { recursive: true });
    writeFileSync(join(homeDir, "compose.json"), '{"name":"attach-test"}');
    const fakeBwrap = join(binDir, "bwrap");
    writeFileSync(
      fakeBwrap,
      `#!/bin/sh
set -euo pipefail
case "$*" in
  *"--ro-bind / /"*) ;;
  *) exit 1 ;;
esac
case "$*" in
  *"--bind $KIT_TEST_HOME /home/agent"*) ;;
  *) exit 1 ;;
esac
case "$*" in
  *"--bind $KIT_TEST_WORKDIR /home/agent/workdir"*) ;;
  *) exit 1 ;;
esac
test -f "$KIT_TEST_HOME/compose.json"
IFS= read -r _
printf '/home/agent\\n/home/agent/workdir\\n'
`,
    );
    chmodSync(fakeBwrap, 0o755);
    const previousPath = process.env.PATH;
    const previousBwrap = process.env.KIT_BWRAP;
    const previousRigBwrap = process.env.RIG_BWRAP;
    process.env.PATH = `${binDir}:${previousPath ?? ""}`;
    // Pin the stub: an ambient RIG_BWRAP would otherwise run real bubblewrap.
    process.env.RIG_BWRAP = fakeBwrap;
    delete process.env.KIT_BWRAP;
    process.env.KIT_ATTACH_NO_TERMINAL = "1";
    process.env.RIG_ATTACH_NO_TERMINAL = "1";
    process.env.KIT_TEST_HOME = homeDir;
    process.env.KIT_TEST_WORKDIR = workdirHostPath;

    const gen = await $`openssl req -x509 -newkey rsa:2048 -nodes -keyout ${KEY} -out ${CERT} -days 1 -subj /CN=localhost`.quiet();
    expect(gen.exitCode).toBe(0);

    const backend: Backend = {
      id: "nix",
      async create(spec) {
        return {
          ...spec,
          status: "running",
          createdAt: new Date().toISOString(),
          attachUrl: `/v1/sessions/${spec.id}/attach`,
          fs: {
            rootStorePath: "/",
            homeDir,
            workdirHostPath,
          },
        };
      },
    };
    const app = createRuntimeApp({
      token: TOKEN,
      store: new SessionStore({ nix: backend }),
    });
    app.listen({
      hostname: "127.0.0.1",
      port: PORT,
      tls: {
        cert: Bun.file(CERT),
        key: Bun.file(KEY),
      },
    });

    let ready = false;
    for (let i = 0; i < 40; i++) {
      try {
        const h = await fetch(`https://127.0.0.1:${PORT}/healthz`, {
          tls: { rejectUnauthorized: false },
        });
        if (h.ok) {
          ready = true;
          break;
        }
      } catch {
        await Bun.sleep(50);
      }
    }
    expect(ready).toBe(true);

    const created = await fetch(`https://127.0.0.1:${PORT}/v1/sessions`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${TOKEN}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        name: "attach-demo",
        agent: "deepwriter",
        backend: "nix",
      }),
      tls: { rejectUnauthorized: false },
    });
    expect(created.status).toBe(201);
    const session = (await created.json()) as { id: string };
    const info = await fetch(
      `https://127.0.0.1:${PORT}/v1/sessions/${session.id}/shell`,
      {
        headers: { authorization: `Bearer ${TOKEN}` },
        tls: { rejectUnauthorized: false },
      },
    );
    const attach = (await info.json()) as { websocketPath: string; live: boolean };
    expect(attach.live).toBe(true);

    const wsUrl = `wss://127.0.0.1:${PORT}${attach.websocketPath}?access_token=${TOKEN}`;
    const ws = new WebSocket(wsUrl, {
      // @ts-expect-error Bun TLS
      tls: { rejectUnauthorized: false },
    });

    const chunks: string[] = [];
    let sent = false;
    await new Promise<void>((resolve, reject) => {
      const t = setTimeout(() => reject(new Error("ws timeout")), 12000);
      ws.onopen = () => {
        /* wait for pty ready */
      };
      ws.onmessage = (ev) => {
        const text = String(ev.data);
        chunks.push(text);
        const all = chunks.join("");
        if (!sent && all.includes("[rig-runtime] pty ready")) {
          sent = true;
          ws.send("echo $HOME; pwd; test -f $HOME/compose.json; exit\n");
        }
        if (all.includes("[rig-runtime] shell exited")) {
          clearTimeout(t);
          resolve();
        }
      };
      ws.onerror = () => {
        clearTimeout(t);
        reject(new Error("ws error"));
      };
      ws.onclose = () => {
        const all = chunks.join("");
        if (all.includes("shell exited")) {
          clearTimeout(t);
          resolve();
        }
      };
    });

    const all = chunks.join("");
    expect(all).toContain("/home/agent");
    expect(all).toContain("/home/agent/workdir");
    expect(all).toContain("[rig-runtime] shell exited (0)");
    try {
      ws.close();
    } catch {
      /* already closed */
    }
    await app.stop();
    if (previousPath === undefined) delete process.env.PATH;
    else process.env.PATH = previousPath;
    if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
    else process.env.KIT_BWRAP = previousBwrap;
    if (previousRigBwrap === undefined) delete process.env.RIG_BWRAP;
    else process.env.RIG_BWRAP = previousRigBwrap;
    delete process.env.KIT_ATTACH_NO_TERMINAL;
    delete process.env.RIG_ATTACH_NO_TERMINAL;
    delete process.env.KIT_TEST_HOME;
    delete process.env.KIT_TEST_WORKDIR;
    rmSync(DIR, { recursive: true, force: true });
  }, 20000);
});
