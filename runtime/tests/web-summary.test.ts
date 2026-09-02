import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRuntimeApp } from "../src/app.ts";
import type { Backend, SessionRecord, SessionSpec } from "../src/backends/types.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

function backendWithFs(
  fs: SessionRecord["fs"],
  createdAt = new Date().toISOString(),
): Backend {
  return {
    id: "nix",
    async create(spec: SessionSpec): Promise<SessionRecord> {
      return {
        ...spec,
        status: "running",
        createdAt,
        fs,
      };
    },
  };
}

function appWithStore(store = new SessionStore({ nix: createTestNixBackend() })) {
  return createRuntimeApp({ token: "secret-token", store });
}

describe("runtime summary page", () => {
  test("GET / is public HTML with an empty session list", async () => {
    const app = appWithStore();
    const res = await app.handle(new Request("http://runtime.test/"));
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toContain("text/html");
    const html = await res.text();
    expect(html).toContain("No agents running");
    expect(html).not.toContain("secret-token");
  });

  test("GET / lists a session that is still creating", async () => {
    const hung = {
      id: "nix" as const,
      create() {
        return new Promise<never>(() => {});
      },
    };
    const store = new SessionStore({ nix: hung });
    const creating = store.beginCreate({
      name: "warming-up",
      agent: "deepwriter",
      backend: "nix",
    });
    store.setProgress(creating.id, "downloading session root 120.0 MiB");
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("warming-up");
    expect(html).toContain("creating");
    expect(html).toContain("downloading session root 120.0 MiB");
  });

  test("GET / lists a running session by name", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const app = appWithStore(store);
    const html = await (await app.handle(new Request("http://runtime.test/"))).text();
    expect(html).toContain("deepwriter-alpha");
    expect(html).not.toContain("No agents running");
  });

  test("GET / omits stopped sessions and keeps idle ones", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "still-warm", agent: "deepwriter" });
    await store.create({ name: "shut-down", agent: "devops" });
    await store.suspend("still-warm");
    await store.stop("shut-down");
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("still-warm");
    expect(html).not.toContain("shut-down");
  });

  test("GET / shows home and root filesystem sizes", async () => {
    const root = mkdtempSync(join(tmpdir(), "rig-root-"));
    const home = mkdtempSync(join(tmpdir(), "rig-home-"));
    writeFileSync(join(home, "notes"), Buffer.alloc(1000));
    writeFileSync(join(root, "store"), Buffer.alloc(2048));
    const store = new SessionStore({
      nix: backendWithFs({
        homeDir: home,
        workdirHostPath: home,
        rootStorePath: root,
      }),
    });
    await store.create({ name: "sized", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("1000 B");
    expect(html).toContain("2.0 KiB");
    expect(html).not.toContain(home);
    expect(html).not.toContain(root);
  });

  test("GET / links the image URL for a registry agent", async () => {
    const image = "https://repo.slopkit.dev/agents/deepwriter@latest";
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "imaged", agent: image });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain(`href="${image}"`);
    expect(html).toContain(image);
  });

  test("GET / shows uptime from createdAt", async () => {
    const createdAt = new Date(Date.now() - 90 * 60 * 1000).toISOString();
    const store = new SessionStore({
      nix: backendWithFs(undefined, createdAt),
    });
    await store.create({ name: "aged", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("1h 30m");
  });

  test("GET / shows RSS of processes bound to the session home", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-mem-home-"));
    const proc = mkdtempSync(join(tmpdir(), "rig-proc-"));
    const pidDir = join(proc, "42");
    mkdirSync(pidDir);
    writeFileSync(join(pidDir, "status"), "Name:\tbwrap\nVmRSS:\t    4096 kB\n");
    writeFileSync(
      join(pidDir, "mountinfo"),
      `36 35 8:2 ${home} /home/agent rw - ext4 /dev/sda1 rw\n`,
    );
    const store = new SessionStore({
      nix: backendWithFs({
        homeDir: home,
        workdirHostPath: home,
        rootStorePath: home,
      }),
    });
    await store.create({ name: "hot", agent: "deepwriter" });
    const app = createRuntimeApp({
      token: "secret-token",
      store,
      procRoot: proc,
    });
    const html = await (await app.handle(new Request("http://runtime.test/"))).text();
    expect(html).toContain("4.0 MiB");
  });

  test("GET / shows a generated avatar for a local agent", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "avatar-me", agent: "deepwriter" });
    const app = appWithStore(store);
    const html = await (await app.handle(new Request("http://runtime.test/"))).text();
    expect(html).toContain('src="/avatars/deepwriter.svg"');
    const avatar = await app.handle(
      new Request("http://runtime.test/avatars/deepwriter.svg"),
    );
    expect(avatar.status).toBe(200);
    expect(avatar.headers.get("content-type")).toContain("image/svg+xml");
    expect(await avatar.text()).toContain("<svg");
  });

  test("GET / uses the catalog avatar URL for a registry image", async () => {
    const image = "https://repo.slopkit.dev/agents/deepwriter@latest";
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "remote-face", agent: image });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain(`src="${image}/avatar.svg"`);
  });

  test("GET / uses catalog page chrome", async () => {
    const html = await (
      await appWithStore().handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("https://ui.slopkit.dev/slopkit-ui.css");
    expect(html).toContain("Bricolage Grotesque");
    expect(html).toContain("vk-stat");
    expect(html).toContain("#84cc16");
  });

  test("GET /v1/sessions still requires a bearer token", async () => {
    const res = await appWithStore().handle(
      new Request("http://runtime.test/v1/sessions"),
    );
    expect(res.status).toBe(401);
  });
});
