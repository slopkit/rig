import { existsSync } from "node:fs";
import type { SessionStore } from "../sessions.ts";
import type { WorkdirSpec } from "../session-fs.ts";
import {
  handleAcpRequest,
  type AcpBridge,
  type JsonRpcRequest,
  type RunHarnessFn,
} from "../acp.ts";
import { attachInfo, shellInfo } from "../attach.ts";
import { createSessionBodySchema } from "../schemas.ts";
import { runtimeLog } from "../log.ts";
import { getSessionLogStore } from "../session-logs.ts";

export type CreateSessionBody = {
  name?: string;
  /** Requested image token for default session names (`deepwriter` → deepwriter, deepwriter-alpha, …). */
  image?: string;
  agent?: string;
  backend?: "nix" | "firecracker";
  work?: { prompt?: string; event?: unknown };
  workdir?: WorkdirSpec;
  env?: Record<string, string>;
};

export type HandlerSet = {
  status: number;
};

function workdirSummary(workdir: WorkdirSpec | undefined): string {
  if (!workdir) return "workdir=default-persistent";
  if (workdir.kind === "clone") {
    return `workdir=clone url=${workdir.url} ref=${workdir.ref ?? "(default)"}`;
  }
  if (workdir.kind === "host") return `workdir=host path=${workdir.path}`;
  return `workdir=persistent name=${workdir.name}`;
}

export async function createSession(
  store: SessionStore,
  body: unknown,
  set: HandlerSet,
) {
  const parsed = createSessionBodySchema.safeParse(body);
  if (!parsed.success) {
    set.status = 400;
    const missingAgent = parsed.error.issues.some((issue) => issue.path[0] === "agent");
    if (missingAgent) return { error: "agent is required" };
    if (parsed.error.issues.some((issue) => issue.path[0] === "workdir")) {
      return { error: "invalid workdir" };
    }
    if (parsed.error.issues.some((issue) => issue.path[0] === "env")) {
      return { error: "invalid env" };
    }
    return { error: "agent is required" };
  }

  const candidate = parsed.data;
  if (candidate.workdir?.kind === "host" && !existsSync(candidate.workdir.path)) {
    set.status = 400;
    return { error: `host workdir does not exist: ${candidate.workdir.path}` };
  }

  const prompt = candidate.work?.prompt;
  runtimeLog(
    `api create name=${candidate.name ?? "(auto)"} agent=${candidate.agent} ` +
      `backend=${candidate.backend ?? "nix"} ${workdirSummary(candidate.workdir)} ` +
      `hasPrompt=${prompt !== undefined} promptBytes=${
        prompt !== undefined ? Buffer.byteLength(prompt, "utf8") : 0
      }`,
  );

  try {
    const session = store.beginCreate({
      name:
        typeof candidate.name === "string" && candidate.name ? candidate.name : undefined,
      image:
        typeof candidate.image === "string" && candidate.image ? candidate.image : undefined,
      agent: candidate.agent,
      backend: candidate.backend,
      work: candidate.work,
      workdir: candidate.workdir,
      env: candidate.env,
    });
    void store.runCreate(session.id).then(
      (record) => {
        runtimeLog(
          `api create settled name=${record.name ?? record.id} ` +
            `id=${record.id} status=${record.status}` +
            (record.error ? ` error=${record.error}` : ""),
        );
      },
      (error) => {
        const message = error instanceof Error ? error.message : String(error);
        runtimeLog(
          `api create runCreate rejected name=${session.name ?? session.id}: ${message}`,
        );
      },
    );
    set.status = 201;
    return session;
  } catch (e) {
    set.status = 400;
    runtimeLog(`api create rejected: ${String(e)}`);
    return { error: String(e) };
  }
}

export function listSessions(store: SessionStore) {
  return { sessions: store.list() };
}

export function getSessionById(store: SessionStore, id: string, set: HandlerSet) {
  const session = store.get(id);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  return session;
}

export function getSessionByName(store: SessionStore, name: string, set: HandlerSet) {
  const session = store.getByName(name);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  return session;
}

export async function getAttachInfo(
  store: SessionStore,
  idOrName: string,
  origin: string,
  set: HandlerSet,
) {
  const session = store.get(idOrName) ?? store.getByName(idOrName);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  await store.whenReady(session.id);
  return attachInfo(store.get(session.id) ?? session, origin);
}

export async function getShellInfo(
  store: SessionStore,
  idOrName: string,
  origin: string,
  set: HandlerSet,
) {
  const session = store.get(idOrName) ?? store.getByName(idOrName);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  await store.whenReady(session.id);
  return shellInfo(store.get(session.id) ?? session, origin);
}

export async function suspendSession(
  store: SessionStore,
  idOrName: string,
  set: HandlerSet,
) {
  try {
    return await store.suspend(idOrName);
  } catch (e) {
    const msg = String(e);
    set.status = /not found/i.test(msg) ? 404 : 400;
    return { error: msg };
  }
}

export async function resumeSession(
  store: SessionStore,
  idOrName: string,
  set: HandlerSet,
) {
  try {
    return await store.resume(idOrName);
  } catch (e) {
    const msg = String(e);
    set.status = /not found/i.test(msg) ? 404 : 400;
    return { error: msg };
  }
}

export async function stopSession(
  store: SessionStore,
  idOrName: string,
  set: HandlerSet,
) {
  try {
    return await store.stop(idOrName);
  } catch (e) {
    const msg = String(e);
    set.status = /not found/i.test(msg) ? 404 : 400;
    return { error: msg };
  }
}

export async function deleteSession(
  store: SessionStore,
  idOrName: string,
  set: HandlerSet,
) {
  try {
    const session = store.get(idOrName) ?? store.getByName(idOrName);
    const deleted = await store.delete(idOrName);
    if (session) getSessionLogStore().clear(session.id);
    return deleted;
  } catch (e) {
    const msg = String(e);
    set.status = /not found/i.test(msg) ? 404 : 400;
    return { error: msg };
  }
}

function rpcMethod(body: unknown): string | undefined {
  if (
    body &&
    typeof body === "object" &&
    "method" in body &&
    typeof (body as { method: unknown }).method === "string"
  ) {
    return (body as { method: string }).method;
  }
  return undefined;
}

export async function postAcp(
  store: SessionStore,
  acp: AcpBridge,
  id: string,
  body: unknown,
  set: HandlerSet,
  runHarness?: RunHarnessFn,
) {
  const session = store.get(id) ?? store.getByName(id);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  if (rpcMethod(body) === "session/prompt") {
    await store.whenReady(session.id);
    let live = store.get(session.id) ?? session;
    if (live.status === "creating") {
      live = await store.whenSettled(live.id);
    }
    if (live.status !== "running" && live.status !== "idle") {
      set.status = 409;
      return { error: `cannot use ACP while session is ${live.status}` };
    }
    return handleAcpRequest(acp, live, body as JsonRpcRequest, runHarness);
  }
  return handleAcpRequest(acp, session, body as JsonRpcRequest, runHarness);
}
