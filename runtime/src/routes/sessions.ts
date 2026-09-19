import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { bearerGuard } from "../auth.ts";
import {
  createSession,
  getAttachInfo,
  getSessionById,
  getSessionByName,
  getShellInfo,
  listSessions,
  postAcp,
  resumeSession,
  stopSession,
  deleteSession,
  suspendSession,
} from "../handlers/sessions.ts";

/** Authenticated `/v1` session HTTP routes. */
export function sessionRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "sessions", prefix: "/v1" })
    .onBeforeHandle(({ request, set }) => bearerGuard(request, deps.token, set))
    .post("/sessions", async ({ body, set }) =>
      createSession(deps.store, body, set),
    )
    .get("/sessions", () => listSessions(deps.store))
    .get("/sessions/by-name/:name", ({ params, set }) =>
      getSessionByName(deps.store, params.name, set),
    )
    .get("/sessions/:id", ({ params, set }) =>
      getSessionById(deps.store, params.id, set),
    )
    .get("/sessions/:id/attach", async ({ params, request, set }) =>
      getAttachInfo(deps.store, params.id, new URL(request.url).origin, set),
    )
    .get("/sessions/:id/shell", async ({ params, request, set }) =>
      getShellInfo(deps.store, params.id, new URL(request.url).origin, set),
    )
    .post("/sessions/:id/acp", async ({ params, body, set }) =>
      postAcp(deps.store, deps.acp, params.id, body, set),
    )
    .post("/sessions/:id/suspend", async ({ params, set }) =>
      suspendSession(deps.store, params.id, set),
    )
    .post("/sessions/:id/resume", async ({ params, set }) =>
      resumeSession(deps.store, params.id, set),
    )
    .post("/sessions/:id/stop", async ({ params, set }) =>
      stopSession(deps.store, params.id, set),
    )
    .delete("/sessions/:id", async ({ params, set }) =>
      deleteSession(deps.store, params.id, set),
    )
    .post("/login-tickets", ({ set }) => {
      set.status = 201;
      return { token: deps.loginTickets.issue() };
    });
}
