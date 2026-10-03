import { describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRuntimeApp } from "../src/app.ts";
import type { Backend, SessionRecord, SessionSpec } from "../src/backends/types.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";
import { transcriptDistDir } from "../src/web/transcript-static.ts";

const hasTranscriptBuild = existsSync(join(transcriptDistDir(), "index.html"));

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

  test("GET / offers a Logs button linking to the session details page", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain('href="/sessions/deepwriter-alpha"');
    expect(html).toMatch(/class="[^"]*logs-btn[^"]*"/);
    expect(html).toContain(">Logs<");
  });

  test("GET / uses a slim vk-navbar whose brand links to the sessions list", async () => {
    const html = await (
      await appWithStore().handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("<vk-navbar");
    expect(html).toContain('brand-href="/"');
    expect(html).toContain('slot="brand"');
    expect(html).toContain("brand-slot");
    expect(html).not.toContain('class="logo-text"');
    expect(html).not.toContain('class="logo-mark"');
  });

  test("GET /sessions/:name has breadcrumbs back to sessions", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/sessions/deepwriter-alpha"),
      )
    ).text();
    expect(html).toContain("<vk-breadcrumb");
    expect(html).toMatch(/items="[^"]*Sessions\|\/,/);
    expect(html).toContain("deepwriter-alpha");
    expect(html).toContain('brand-href="/"');
  });

  test("GET /sessions/:name fills the viewport with log panes", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/sessions/deepwriter-alpha"),
      )
    ).text();
    expect(html).toContain("session-page");
    expect(html).toContain("session-stage");
    expect(html).not.toMatch(/<h[12] class="hero-title"/);
    expect(html).not.toContain('class="site-footer"');
  });

  test("GET /sessions/:name renders Session and Process tabs", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const res = await appWithStore(store).handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha"),
    );
    expect(res.status).toBe(200);
    const html = await res.text();
    expect(html).toContain("deepwriter-alpha");
    expect(html).toContain('data-tab="session"');
    expect(html).toContain('data-tab="process"');
    expect(html).toContain("/v1/sessions/");
    expect(html).toContain("/logs/ws");
    expect(html).toContain("<slopkit-chat");
    expect(html).not.toContain("<iframe");
    expect(html).toContain('id="pane-session"');
    expect(html).toContain("<pre id=\"pane-process\"");
    expect(html).toContain("/transcript?");
  });

  test("GET /sessions/:name process stream sends application pings", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/sessions/deepwriter-alpha", {
          headers: { cookie: "rig-runtime-token=secret-token" },
        }),
      )
    ).text();
    expect(html).toContain('JSON.stringify({ type: "ping" })');
    expect(html).toContain("Disconnected — retrying…");
  });

  test.skipIf(!hasTranscriptBuild)("GET /transcript serves the Elements session UI", async () => {
    const res = await appWithStore().handle(
      new Request("http://runtime.test/transcript"),
    );
    expect(res.status).toBe(200);
    const html = await res.text();
    expect(html).toContain('id="root"');
    expect(html).toContain("/transcript/assets/");
  });

  test("transcript App renders a jump list for user prompts", async () => {
    const src = await Bun.file(
      new URL("../web-transcript/src/App.tsx", import.meta.url),
    ).text();
    expect(src).toContain("userPromptNav");
    expect(src).toContain("Jump to prompt");
    expect(src).toContain("id={prompt.id}");
    expect(src).toContain("openLogsWebSocket");
  });

  test("transcript App renders thought chunks with Elements Reasoning", async () => {
    const src = await Bun.file(
      new URL("../web-transcript/src/App.tsx", import.meta.url),
    ).text();
    expect(src).toContain("ReasoningContent");
    expect(src).toContain("ReasoningTrigger");
    expect(src).toContain('item.kind === "thought"');
  });

  test("transcript MessageResponse renders markdown with Streamdown", async () => {
    const src = await Bun.file(
      new URL(
        "../web-transcript/src/components/ai-elements/message.tsx",
        import.meta.url,
      ),
    ).text();
    expect(src).toContain("Streamdown");
    expect(src).toContain("<Streamdown>{children}</Streamdown>");
  });

  test.skipIf(!hasTranscriptBuild)("GET /transcript CodeBlock uses Shiki", async () => {
    const app = appWithStore();
    const html = await (
      await app.handle(new Request("http://runtime.test/transcript"))
    ).text();
    const jsPath = html.match(/src="(\/transcript\/assets\/[^"]+\.js)"/)?.[1];
    expect(jsPath).toBeTruthy();
    const js = await (
      await app.handle(new Request(`http://runtime.test${jsPath}`))
    ).text();
    expect(js).toContain("github-dark");
    expect(js).toContain("github-light");
    expect(js).toMatch(/shiki\/wasm|wasm-/);
  });

  test("GET /sessions/:name is 404 for unknown sessions", async () => {
    const res = await appWithStore().handle(
      new Request("http://runtime.test/sessions/missing"),
    );
    expect(res.status).toBe(404);
  });

  test("GET / shows settings and a disabled Stop button without a token", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain('data-open-settings');
    expect(html).toContain("<vk-modal");
    expect(html).toContain('id="settings"');
    expect(html).not.toMatch(/<vk-modal[^>]*\sopen[\s>]/);
    expect(html).toContain('action="/settings/token"');
    expect(html).toContain('name="token"');
    expect(html).toContain('action="/sessions/deepwriter-alpha/stop"');
    expect(html).toContain('class="stop-btn" disabled');
    expect(html).toContain("Enter an API token to start and stop agents.");
    expect(html).not.toContain("secret-token");
  });

  test("GET / does not offer Stop while a session is still creating", async () => {
    const hung = {
      id: "nix" as const,
      create() {
        return new Promise<never>(() => {});
      },
    };
    const store = new SessionStore({ nix: hung });
    store.beginCreate({
      name: "warming-up",
      agent: "deepwriter",
      backend: "nix",
    });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("warming-up");
    expect(html).not.toContain('action="/sessions/warming-up/stop"');
  });

  test("POST /settings/token stores the token in an HttpOnly cookie", async () => {
    const res = await appWithStore().handle(
      new Request("http://runtime.test/settings/token", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: "token=secret-token",
      }),
    );
    expect(res.status).toBe(303);
    expect(res.headers.get("location")).toBe("/");
    const cookie = res.headers.get("set-cookie") ?? "";
    expect(cookie).toContain("rig-runtime-token=secret-token");
    expect(cookie.toLowerCase()).toContain("httponly");
  });

  test("GET / enables Stop when the cookie token is valid", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/", {
          headers: { cookie: "rig-runtime-token=secret-token" },
        }),
      )
    ).text();
    expect(html).toContain('action="/sessions/deepwriter-alpha/stop"');
    expect(html).toContain('class="stop-btn">Stop');
    expect(html).not.toContain('class="stop-btn" disabled');
    expect(html).toContain("Token saved.");
    expect(html).not.toContain("secret-token");
  });

  test("GET / keeps Stop disabled when the cookie token is invalid", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/", {
          headers: { cookie: "rig-runtime-token=wrong-token" },
        }),
      )
    ).text();
    expect(html).toContain('class="stop-btn" disabled');
    expect(html).toContain("Token is invalid.");
    expect(html).toMatch(/<vk-modal[^>]*\sopen[\s>]/);
    expect(html).not.toContain("wrong-token");
  });

  test("POST /sessions/:name/stop without a token is unauthorized", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const res = await appWithStore(store).handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha/stop", {
        method: "POST",
      }),
    );
    expect(res.status).toBe(401);
    expect(store.getByName("deepwriter-alpha")?.status).toBe("running");
  });

  test("POST /sessions/:name/stop with an invalid cookie is unauthorized", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const res = await appWithStore(store).handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha/stop", {
        method: "POST",
        headers: { cookie: "rig-runtime-token=wrong-token" },
      }),
    );
    expect(res.status).toBe(401);
    expect(store.getByName("deepwriter-alpha")?.status).toBe("running");
  });

  test("POST /sessions/:name/stop with a valid cookie stops and redirects home", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const app = appWithStore(store);
    const res = await app.handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha/stop", {
        method: "POST",
        headers: { cookie: "rig-runtime-token=secret-token" },
      }),
    );
    expect(res.status).toBe(303);
    expect(res.headers.get("location")).toBe("/");
    expect(store.getByName("deepwriter-alpha")?.status).toBe("stopped");
    const html = await (await app.handle(new Request("http://runtime.test/"))).text();
    expect(html).not.toContain("deepwriter-alpha");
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

  test("GET / uses agent.avatar from the pulled card", async () => {
    const specUrl = "https://agency.slopkit.dev/avatars/richard.png";
    const store = new SessionStore({
      nix: {
        id: "nix",
        async create(spec: SessionSpec): Promise<SessionRecord> {
          return {
            ...spec,
            status: "running",
            createdAt: new Date().toISOString(),
            avatarUrl: specUrl,
          };
        },
      },
    });
    await store.create({
      name: "spec-face",
      agent: "https://repo.slopkit.dev/agents/agency-scaffolder@latest",
    });
    const html = await (
      await appWithStore(store).handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain(`src="${specUrl}"`);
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

  test("GET / has a form to start a session with a custom prompt", async () => {
    const html = await (
      await appWithStore().handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain('action="/sessions"');
    expect(html).toContain('name="agent"');
    expect(html).toContain('name="prompt"');
    expect(html).toContain("<textarea");
  });

  test("GET / start form lists latest pulled agents with avatars", async () => {
    const app = createRuntimeApp({
      token: "secret-token",
      store: new SessionStore({ nix: createTestNixBackend() }),
      startAgents: [
        {
          name: "slack-agent",
          tag: "latest",
          image: "https://repo.slopkit.dev/agents/slack-agent@latest",
          avatarSrc: "/avatars/slack-agent.svg",
        },
        {
          name: "deepwriter",
          tag: "8381ec82",
          image: "https://repo.slopkit.dev/agents/deepwriter@8381ec82",
          avatarSrc: "/avatars/deepwriter.svg",
        },
      ],
    });
    const html = await (
      await app.handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toContain("<vk-combobox");
    expect(html).toContain("<vk-avatar");
    expect(html).toContain("slack-agent");
    expect(html).toContain("@latest");
    expect(html).toContain("https://repo.slopkit.dev/agents/slack-agent@latest");
    expect(html).toContain("https://repo.slopkit.dev/agents/deepwriter@8381ec82");
    expect(html).not.toContain("slack-agent@abc123");
  });

  test("GET / disables start until an API token is saved", async () => {
    const html = await (
      await appWithStore().handle(new Request("http://runtime.test/"))
    ).text();
    expect(html).toMatch(/class="[^"]*start-btn[^"]*"\s+disabled/);
  });

  test("POST /sessions without a token is unauthorized", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const res = await appWithStore(store).handle(
      new Request("http://runtime.test/sessions", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: "agent=deepwriter&prompt=hello",
      }),
    );
    expect(res.status).toBe(401);
    expect(store.list()).toHaveLength(0);
  });

  test("POST /sessions with a valid cookie creates the session and redirects to it", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const res = await appWithStore(store).handle(
      new Request("http://runtime.test/sessions", {
        method: "POST",
        headers: {
          cookie: "rig-runtime-token=secret-token",
          "content-type": "application/x-www-form-urlencoded",
        },
        body: "agent=deepwriter&prompt=review+this",
      }),
    );
    expect(res.status).toBe(303);
    expect(res.headers.get("location")).toBe("/sessions/deepwriter");
    const session = store.getByName("deepwriter");
    expect(session).toBeDefined();
    expect(session?.agent).toBe("deepwriter");
    expect(session?.work?.prompt).toBe("review this");
    const body = await res.text();
    expect(body).not.toContain("{");
    expect(body).not.toContain('"id"');
  });

  test("GET /sessions/:name forwards composer events to the prompt endpoint", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const html = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/sessions/deepwriter-alpha"),
      )
    ).text();
    expect(html).toContain('"/sessions/deepwriter-alpha/prompt"');
    expect(html).toContain('addEventListener("prompt"');
  });

  test("GET /sessions/:name connects the chat element only with a cookie token", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const anonymous = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/sessions/deepwriter-alpha"),
      )
    ).text();
    expect(anonymous).toContain("const valid = false;");
    const authed = await (
      await appWithStore(store).handle(
        new Request("http://runtime.test/sessions/deepwriter-alpha", {
          headers: { cookie: "rig-runtime-token=secret-token" },
        }),
      )
    ).text();
    expect(authed).toContain("const valid = true;");
  });

  test("POST /sessions/:name/prompt without a token is unauthorized", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const res = await appWithStore(store).handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha/prompt", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: "prompt=hello",
      }),
    );
    expect(res.status).toBe(401);
  });

  test("POST /sessions/:name/prompt with a valid cookie queues the prompt", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const seen: string[] = [];
    const app = createRuntimeApp({
      token: "secret-token",
      store,
      triggerRunHarness: async (_session, work) => {
        seen.push(work?.prompt ?? "");
        return { code: 0, stopReason: "end_turn", output: "ok" };
      },
    });
    const res = await app.handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha/prompt", {
        method: "POST",
        headers: {
          cookie: "rig-runtime-token=secret-token",
          "content-type": "application/x-www-form-urlencoded",
        },
        body: "prompt=hello+from+the+ui",
      }),
    );
    expect(res.status).toBe(303);
    expect(res.headers.get("location")).toBe("/sessions/deepwriter-alpha");
    const deadline = Date.now() + 1000;
    while (seen.length === 0 && Date.now() < deadline) {
      await Bun.sleep(10);
    }
    expect(seen).toEqual(["hello from the ui"]);
  });

  test("POST /sessions/:name/prompt with Accept application/json does not redirect", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const app = createRuntimeApp({
      token: "secret-token",
      store,
      triggerRunHarness: async () => ({
        code: 0,
        stopReason: "end_turn",
        output: "ok",
      }),
    });
    const res = await app.handle(
      new Request("http://runtime.test/sessions/deepwriter-alpha/prompt", {
        method: "POST",
        headers: {
          cookie: "rig-runtime-token=secret-token",
          "content-type": "application/x-www-form-urlencoded",
          accept: "application/json",
        },
        body: "prompt=keep+the+socket",
      }),
    );
    expect(res.status).toBe(202);
    expect(await res.json()).toEqual({ ok: true });
  });
});
