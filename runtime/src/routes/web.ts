import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { generatedAvatar, summaryPageHtml } from "../handlers/web.ts";

/** Public HTML summary of sessions on this supervisor. */
export function webRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "web" })
    .get("/", ({ set }) => {
      set.headers["content-type"] = "text/html; charset=utf-8";
      return summaryPageHtml(deps.store.list(), {
        procRoot: deps.procRoot ?? "/proc",
      });
    })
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
