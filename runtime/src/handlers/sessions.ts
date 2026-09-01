import { existsSync } from "node:fs";
import type { SessionStore } from "../sessions.ts";
import {
  parseWorkdirSpec,
  type WorkdirSpec,
} from "../session-fs.ts";
import {
  handleAcpRequest,
  type AcpBridge,
  type JsonRpcRequest,
} from "../acp.ts";
import { attachInfo } from "../attach.ts";

export type CreateSessionBody = {
  name?: string;
  /** Requested image token for default session names (`deepwriter` → deepwriter, deepwriter-alpha, …). */
  image?: string;
  agent?: string;
  backend?: "nix" | "firecracker";
  work?: { prompt?: string; event?: unknown };
  workdir?: WorkdirSpec;
};

export type HandlerSet = {
  status: number;
};

export async function createSession(
  store: SessionStore,
  body: unknown,
  set: HandlerSet,
) {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    set.status = 400;
    return { error: "agent is required" };
  }

  const candidate = body as Record<string, unknown>;
  if (typeof candidate.agent !== "string" || !candidate.agent) {
    set.status = 400;
    return { error: "agent is required" };
  }

  const workdir = candidate.workdir === undefined
    ? undefined
    : parseWorkdirSpec(candidate.workdir);
  if (candidate.workdir !== undefined && !workdir) {
    set.status = 400;
    return { error: "invalid workdir" };
  }

  if (workdir?.kind === "host" && !existsSync(workdir.path)) {
    set.status = 400;
    return { error: `host workdir does not exist: ${workdir.path}` };
  }

  try {
    const session = await store.create({
      name: typeof candidate.name === "string" && candidate.name
        ? candidate.name
        : undefined,
      image: typeof candidate.image === "string" && candidate.image
        ? candidate.image
        : undefined,
      agent: candidate.agent,
      backend: candidate.backend as CreateSessionBody["backend"],
      work: candidate.work as CreateSessionBody["work"],
      workdir,
    });
    set.status = 201;
    return session;
  } catch (e) {
    set.status = 400;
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

export function getAttachInfo(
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
  return attachInfo(session, origin);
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
    return await store.delete(idOrName);
  } catch (e) {
    const msg = String(e);
    set.status = /not found/i.test(msg) ? 404 : 400;
    return { error: msg };
  }
}

export async function postAcp(
  store: SessionStore,
  acp: AcpBridge,
  id: string,
  body: unknown,
  set: HandlerSet,
) {
  const session = store.get(id) ?? store.getByName(id);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  if (!body || typeof body !== "object" || typeof (body as { method?: unknown }).method !== "string") {
    set.status = 400;
    return {
      jsonrpc: "2.0",
      id: null,
      error: { code: -32600, message: "Invalid Request: method required" },
    };
  }
  return handleAcpRequest(acp, session, body as JsonRpcRequest);
}
