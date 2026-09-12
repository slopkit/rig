/**
 * Trigger prompt delivery.
 *
 * After auth + match + dedup, the webhook ingress fans out one rendered
 * prompt per matching trigger that declares a `prompt`. The supervisor is
 * vendor-blind: it only knows the prompt relative path from `triggers.json`
 * and the request render context.
 *
 * Session upsert:
 *   - Name = `?session` query, else the agent image name (what `session create`
 *     picks when no name is given).
 *   - Exists running / idle / creating → prompt.
 *   - Exists suspended → resume then prompt.
 *   - Exists stopped / failed → 409 (no prompt).
 *   - Missing → create with optional workdir query, then prompt.
 *
 * The prompt is rendered with Mustache over `{ payload, headers, query, body }`
 * and delivered through the existing harness path (`runSessionHarness`),
 * queued per session id via `enqueueSessionWork` so an in-flight prompt on the
 * same session runs after the current one. The 202 is returned once the
 * prompt is accepted (queued); the harness run itself is fire-and-forget so a
 * slow model does not hold the webhook open.
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

import type { SessionStore } from "../sessions.ts";
import type { SessionRecord } from "../backends/types.ts";
import type { WorkdirSpec } from "../schemas.ts";
import {
  beginSessionTurn,
  completeSessionTurn,
  type AcpBridge,
  type RunHarnessFn,
} from "../acp.ts";
import {
  enqueueSessionWork,
  runSessionHarness,
} from "../harness-runner.ts";
import { runtimeLog } from "../log.ts";
import { getSessionLogStore, type SessionLogStore } from "../session-logs.ts";
import { imageNameBase } from "../session-names.ts";
import { renderTemplate, type RenderContext } from "./mustache.ts";
import type { TriggersFile } from "./catalog.ts";

export type PromptDeliveryResult = {
  /** HTTP status for the webhook response: 202 (accept) or 409 (dead session). */
  status: 202 | 409;
  /** Session name that was upserted, if any prompt trigger fired. */
  session?: string;
};

export type PromptDeps = {
  store: SessionStore;
  acp: AcpBridge;
  /** Override the harness runner (tests inject a stub). */
  runHarness?: RunHarnessFn;
  /** Process log sink for `trigger` frames. Defaults to the shared store. */
  logs?: SessionLogStore;
};

/**
 * Session a webhook's prompts target, plus the workdir its create would use.
 * `session name = ?session`, else the agent image name (what `session create`
 * picks when no name is given).
 */
export type PromptSessionTarget = {
  sessionName: string;
  workdir?: WorkdirSpec;
};

export type ResolvedTriggerSession = {
  /** 409 when the target session is stopped/failed; 202 otherwise. */
  status: 202 | 409;
  /** Present whenever a session record exists (including stopped/failed). */
  session?: SessionRecord;
};

/** Filter args for prompt triggers — shared by the resolve and deliver steps. */
export type PromptTriggerSelection = {
  triggers: TriggersFile["triggers"];
  providerId: string;
  matchedKindNames: string[];
  routeParams?: Record<string, string>;
};

/**
 * Fan out: render + queue one prompt per matching trigger that declares a
 * `prompt`. `:trigger` route params (when present) narrow to one trigger name.
 * Returns `{ status, session? }` for the webhook response.
 *
 * The upsert (create / resume / whenSettled) is awaited; the harness run
 * itself is fire-and-forget (queued per session id) so a slow model does not
 * block the 202. Callers that already resolved the session (webhook ingress
 * resolves before handler fan-out so handler IO can be teed onto it) pass
 * `targets` + `resolved` to skip a second upsert.
 */
export async function deliverTriggerPrompts(args: {
  home: string;
  triggers: TriggersFile["triggers"];
  providerId: string;
  matchedKindNames: string[];
  routeParams?: Record<string, string>;
  agent: string;
  renderCtx: RenderContext;
  deps: PromptDeps;
  /** Pre-filtered prompt triggers; selected again when omitted. */
  targets?: TriggersFile["triggers"];
  /** Session already upserted by `resolveTriggerSession`. */
  resolved?: ResolvedTriggerSession;
}): Promise<PromptDeliveryResult> {
  const targets = args.targets ?? selectPromptTriggers(args);
  if (targets.length === 0) return { status: 202 };

  const resolved =
    args.resolved ??
    (await resolveTriggerSession({
      agent: args.agent,
      ...promptSessionTarget(args.agent, args.renderCtx),
      deps: args.deps,
    }));
  if (resolved.status === 409 || !resolved.session) return { status: 409 };
  const session = resolved.session;

  for (const t of targets) {
    const promptPath = join(args.home, t.prompt!);
    const template = existsSync(promptPath)
      ? readFileSync(promptPath, "utf8")
      : "";
    enqueuePrompt(session, renderTemplate(template, args.renderCtx), args.deps);
  }

  return { status: 202, session: session.name ?? undefined };
}

/**
 * Session name + workdir a webhook's prompt triggers target. Without
 * `?session` the name is the default `session create` would pick from the
 * image, so the documented webhook URL (no query at all) keeps talking to one
 * session instead of allocating support, support-alpha, support-bravo, … per
 * event.
 */
export function promptSessionTarget(
  agent: string,
  renderCtx: RenderContext,
): PromptSessionTarget {
  return {
    sessionName: renderCtx.query.get("session") ?? defaultSessionName(agent),
    workdir: workdirFromQuery(renderCtx.query),
  };
}

/**
 * Session name for a webhook with no `?session`: the agent image name, which is
 * what `session create` allocates first for that image. An image ref that has
 * no usable leaf falls back to the raw agent string.
 */
function defaultSessionName(agent: string): string {
  try {
    return imageNameBase(agent);
  } catch {
    return agent;
  }
}

export function selectPromptTriggers(
  args: PromptTriggerSelection,
): TriggersFile["triggers"] {
  const triggerParam = args.routeParams?.trigger;
  return args.triggers.filter((t) => {
    if (t.provider !== args.providerId) return false;
    if (!args.matchedKindNames.includes(t.kind)) return false;
    if (!t.prompt) return false;
    if (triggerParam !== undefined && t.name !== triggerParam) return false;
    return true;
  });
}

/**
 * Upsert (create / resume / wait for settle) the session a webhook's prompts
 * target, once per request. Rejection is a 409 and never throws; the reject
 * notice lands on the session as a `trigger` frame when a record exists.
 */
export async function resolveTriggerSession(args: {
  agent: string;
  sessionName: string;
  workdir?: WorkdirSpec;
  deps: PromptDeps;
}): Promise<ResolvedTriggerSession> {
  const { store } = args.deps;
  const existing = store.getByName(args.sessionName);

  let session: SessionRecord;
  if (existing) {
    if (existing.status === "stopped" || existing.status === "failed") {
      return rejectTriggerSession(
        args.deps,
        existing,
        `is ${existing.status}`,
      );
    }
    if (existing.status === "creating") {
      session = await store.whenSettled(existing.id);
    } else {
      session = existing;
    }
    if (session.status === "suspended" || session.status === "idle") {
      session = await store.resume(session.id);
    }
    if (session.status === "stopped" || session.status === "failed") {
      return rejectTriggerSession(
        args.deps,
        session,
        `settled to ${session.status}`,
      );
    }
  } else {
    const record = store.beginCreate({
      name: args.sessionName,
      image: args.agent,
      agent: args.agent,
      backend: "nix",
      workdir: args.workdir,
    });
    session = await store.runCreate(record.id);
    if (session.status === "failed") {
      return rejectTriggerSession(
        args.deps,
        session,
        `failed to create: ${session.error ?? ""}`,
      );
    }
  }

  return { status: 202, session };
}

function rejectTriggerSession(
  deps: PromptDeps,
  session: SessionRecord,
  why: string,
): ResolvedTriggerSession {
  const message = `trigger prompt rejected: session '${session.name ?? session.id}' ${why}`;
  runtimeLog(message);
  appendTriggerFrame(deps, session.id, `${message}\n`);
  return { status: 409, session };
}

/**
 * Queue the rendered prompt through `enqueueSessionWork` + `runSessionHarness`.
 * The run is fire-and-forget, so the webhook answers before the model does.
 */
function enqueuePrompt(
  session: SessionRecord,
  prompt: string,
  deps: PromptDeps,
): void {
  const { acp, runHarness } = deps;
  const message =
    `trigger prompt enqueue session=${session.name ?? session.id} ` +
    `promptBytes=${Buffer.byteLength(prompt, "utf8")}`;
  runtimeLog(message);
  appendTriggerFrame(deps, session.id, `${message}\n`);

  void enqueueSessionWork(session.id, async () => {
    const run = runHarness ?? runSessionHarness;
    beginSessionTurn(acp, session.id, prompt);
    const result = await run(session, { prompt }, {
      onUpdate: (update) => {
        acp.pushUpdate(session.id, update);
      },
    });
    completeSessionTurn(
      acp,
      session.id,
      result.output || `exited ${result.code}`,
      result.updates,
      { streamedUpdates: result.streamedUpdates },
    );
  });
}

/** Trigger notices ride the Process tab; the runtime log keeps the same text. */
function appendTriggerFrame(
  deps: PromptDeps,
  sessionId: string,
  text: string,
): void {
  const logs = deps.logs ?? getSessionLogStore();
  logs.append(sessionId, {
    stream: "process",
    channel: "stdout",
    category: "trigger",
    text,
  });
}

/**
 * Build a `WorkdirSpec` from the webhook query string per the spec:
 * `workdirHost` (host bind), `workdirClone` + optional `workdirRef` (clone),
 * `workdir` (persistent name). Returns undefined when none are set (the
 * backend default applies).
 */
export function workdirFromQuery(query: URLSearchParams): WorkdirSpec | undefined {
  const host = query.get("workdirHost");
  if (host) return { kind: "host", path: host };
  const clone = query.get("workdirClone");
  if (clone) {
    const ref = query.get("workdirRef");
    return ref ? { kind: "clone", url: clone, ref } : { kind: "clone", url: clone };
  }
  const persistent = query.get("workdir");
  if (persistent) return { kind: "persistent", name: persistent };
  return undefined;
}
