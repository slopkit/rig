import { Elysia } from "elysia";
import { healthz } from "../handlers/health.ts";

/** Public health route (no auth). */
export function healthRoutes() {
  return new Elysia({ name: "health" }).get("/healthz", () => healthz());
}
