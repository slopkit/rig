import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { accessTokenOk } from "../auth.ts";
import {
  generatedAvatar,
  sessionDetailPageHtml,
  summaryPageHtml,
} from "../handlers/web.ts";
import { createSession, stopSession } from "../handlers/sessions.ts";
import { enqueueSessionTurn } from "../session-turn.ts";
import { runtimeLog } from "../log.ts";
import {
  readCookie,
  TOKEN_COOKIE,
  tokenCookieHeader,
} from "../web/token-cookie.ts";
import type { TokenState } from "../web/page.ts";
import { listStartAgents } from "../web/start-agents.ts";
import {
  transcriptAssetPath,
  transcriptContentType,
} from "../web/transcript-static.ts";

/** Public HTML summary of sessions on this runtime. */
export function webRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "web" })
    .onBeforeHandle(({ request, set }) => {
      if (request.method !== "GET") return;
      const url = new URL(request.url);
      const ticket = url.searchParams.get("login");
      if (!ticket) return;
      if (!deps.loginTickets.redeem(ticket)) {
        set.status = 401;
        return { error: "invalid login ticket" };
      }
      url.searchParams.delete("login");
      const search = url.searchParams.toString();
      set.status = 303;
      set.headers.location = url.pathname + (search ? `?${search}` : "");
      set.headers["set-cookie"] = tokenCookieHeader(
        deps.token,
        url.protocol === "https:",
      );
      return "";
    })
    .get("/", ({ request, set }) => {
      set.headers["content-type"] = "text/html; charset=utf-8";
      return summaryPageHtml(deps.store.list(), {
        procRoot: deps.procRoot ?? "/proc",
        tokenState: tokenStateFromRequest(request, deps.token),
        startAgents: deps.startAgents ?? listStartAgents(),
      });
    })
    .post("/sessions", async ({ request, set }) => {
      const token = readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
      if (!accessTokenOk(token, deps.token)) {
        set.status = 401;
        return { error: "unauthorized" };
      }
      const form = await formParams(request);
      const agent = form.get("agent")?.trim() ?? "";
      const prompt = form.get("prompt")?.trim() ?? "";
      const name = form.get("name")?.trim() || undefined;
      const result = await createSession(
        deps.store,
        {
          agent,
          image: agent,
          name,
          work: prompt ? { prompt } : undefined,
        },
        set,
      );
      if (set.status !== 201 || !result || typeof result !== "object" || !("id" in result)) {
        return result;
      }
      const session = result as { id: string; name?: string };
      set.status = 303;
      set.headers.location = `/sessions/${encodeURIComponent(session.name ?? session.id)}`;
      return "";
    })
    .get("/sessions/:name", ({ params, request, set }) => {
      const session =
        deps.store.getByName(params.name) ?? deps.store.get(params.name);
      if (!session) {
        set.status = 404;
        return { error: "not found" };
      }
      set.headers["content-type"] = "text/html; charset=utf-8";
      return sessionDetailPageHtml(session, {
        tokenState: tokenStateFromRequest(request, deps.token),
      });
    })
    .post("/sessions/:name/prompt", async ({ params, request, set }) => {
      const token = readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
      if (!accessTokenOk(token, deps.token)) {
        set.status = 401;
        return { error: "unauthorized" };
      }
      const session =
        deps.store.getByName(params.name) ?? deps.store.get(params.name);
      if (!session) {
        set.status = 404;
        return { error: "not found" };
      }
      await deps.store.whenReady(session.id);
      const prompt = (await formParams(request)).get("prompt")?.trim() ?? "";
      if (!prompt) {
        set.status = 400;
        return { error: "prompt is required" };
      }
      let live = deps.store.get(session.id) ?? session;
      if (live.status === "creating") {
        live = await deps.store.whenSettled(live.id);
      }
      if (live.status === "idle" || live.status === "suspended") {
        live = await deps.store.resume(live.id);
      }
      if (live.status !== "running" && live.status !== "idle") {
        set.status = 409;
        return { error: `cannot prompt while session is ${live.status}` };
      }
      void enqueueSessionTurn(live, { prompt }, {
        bridge: deps.acp,
        runHarness: deps.triggerRunHarness,
      }).catch((err) => {
        runtimeLog(
          `web prompt failed session=${live.name ?? live.id} ` +
            `${err instanceof Error ? err.message : String(err)}`,
        );
      });
      const accept = request.headers.get("accept") ?? "";
      if (accept.includes("application/json")) {
        set.status = 202;
        return { ok: true };
      }
      set.status = 303;
      set.headers.location = `/sessions/${encodeURIComponent(live.name ?? live.id)}`;
      return "";
    })
    .post("/settings/token", async ({ request, set }) => {
      const body = await request.text();
      const token = new URLSearchParams(body).get("token")?.trim() ?? "";
      set.status = 303;
      const referer = request.headers.get("referer");
      set.headers.location =
        referer && new URL(referer).pathname.startsWith("/sessions/")
          ? new URL(referer).pathname
          : "/";
      set.headers["set-cookie"] = tokenCookieHeader(
        token,
        new URL(request.url).protocol === "https:",
      );
      return "";
    })
    .post("/sessions/:name/stop", async ({ params, request, set }) => {
      const token = readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
      if (!accessTokenOk(token, deps.token)) {
        set.status = 401;
        return { error: "unauthorized" };
      }
      const result = await stopSession(deps.store, params.name, set);
      if (set.status === 404 || set.status === 400) return result;
      set.status = 303;
      set.headers.location = "/";
      return "";
    })
    .get("/transcript", ({ set }) => serveTranscript("/transcript/", set))
    .get("/transcript/", ({ set }) => serveTranscript("/transcript/", set))
    .get("/transcript/*", ({ request, set }) =>
      serveTranscript(new URL(request.url).pathname, set),
    )
    .get("/avatars/:file", ({ params, set }) => {
      const name = params.file.replace(/\.svg$/i, "");
      const avatar = generatedAvatar(name);
      if (!avatar) {
        set.status = 404;
        return { error: "not found" };
      }
      set.headers["content-type"] = avatar.type;
      return avatar.body;
    });
}

async function formParams(request: Request): Promise<URLSearchParams> {
  return new URLSearchParams(await request.text());
}

function serveTranscript(
  urlPath: string,
  set: { status?: number | string; headers: Record<string, string> },
) {
  const file = transcriptAssetPath(urlPath);
  if (!file) {
    set.status = 404;
    return { error: "transcript ui not built" };
  }
  set.headers["content-type"] = transcriptContentType(file);
  return Bun.file(file);
}

function tokenStateFromRequest(request: Request, expected: string): TokenState {
  const token = readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
  if (!token) return "missing";
  return accessTokenOk(token, expected) ? "valid" : "invalid";
}
