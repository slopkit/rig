import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { accessTokenOk } from "../auth.ts";
import {
  generatedAvatar,
  sessionDetailPageHtml,
  summaryPageHtml,
} from "../handlers/web.ts";
import { stopSession } from "../handlers/sessions.ts";
import {
  readCookie,
  TOKEN_COOKIE,
  tokenCookieHeader,
} from "../web/token-cookie.ts";
import type { TokenState } from "../web/page.ts";
import {
  transcriptAssetPath,
  transcriptContentType,
} from "../web/transcript-static.ts";

/** Public HTML summary of sessions on this supervisor. */
export function webRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "web" })
    .get("/", ({ request, set }) => {
      set.headers["content-type"] = "text/html; charset=utf-8";
      return summaryPageHtml(deps.store.list(), {
        procRoot: deps.procRoot ?? "/proc",
        tokenState: tokenStateFromRequest(request, deps.token),
      });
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
