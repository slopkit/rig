/**
 * Trigger prompt delivery.
 *
 * After auth + match + dedup, the webhook ingress fans out one rendered
 * prompt per matching trigger that declares a `prompt`. The supervisor is
 * vendor-blind: it only knows the prompt relative path from `triggers.json`
 * and the request render context.
 *
 * Session upsert:
 *   - Name = `?session` query, else Mustache `session` on the matching
 *     trigger (prefixed with the agent leaf), else the agent image name.
 *   - Live exact name or live NATO sibling → prompt.
 *   - Suspended / idle → resume then prompt.
 *   - `?session=` stopped / failed → 409 (no prompt).
 *   - Unpinned dead name → live NATO sibling, or allocate from that base.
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
import { allocateFromBase, imageNameBase, isNatoSibling } from "../session-names.ts";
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
 * `session name = ?session`, else the rendered trigger `session` template
 * (agent-prefixed), else the agent image name.
 */
export type PromptSessionTarget = {
  sessionName: string;
  workdir?: WorkdirSpec;
  /** True when the webhook named the session with `?session=`. */
  pinned: boolean;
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
      ...promptSessionTarget(
        args.agent,
        args.renderCtx,
        sessionTemplateOf(targets),
      ),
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
 * `?session` the name is the rendered `session` template (prefixed with the
 * agent leaf), else the agent image name.
 */
export function promptSessionTarget(
  agent: string,
  renderCtx: RenderContext,
  template?: string | null,
): PromptSessionTarget {
  const requested = renderCtx.query.get("session");
  return {
    sessionName: requested
      ? requested
      : canonicalTriggerSessionName(agent, renderCtx, template),
    workdir: workdirFromQuery(renderCtx.query),
    pinned: Boolean(requested),
  };
}

const SESSION_NAME_ILLEGAL = /[^A-Za-z0-9._-]/g;

/** Unpinned session name: template → sanitize → prefix agent leaf. */
export function canonicalTriggerSessionName(
  agent: string,
  renderCtx: RenderContext,
  template?: string | null,
): string {
  const fallback = defaultSessionName(agent);
  if (!template) return fallback;
  const rendered = renderTemplate(template, renderCtx).replace(
    SESSION_NAME_ILLEGAL,
    "",
  );
  if (!rendered) return fallback;
  if (rendered === fallback || rendered.startsWith(`${fallback}-`)) {
    return rendered;
  }
  return `${fallback}-${rendered}`;
}

export function sessionTemplateOf(
  triggers: TriggersFile["triggers"],
): string | undefined {
  for (const t of triggers) {
    if (t.session) return t.session;
  }
  return undefined;
}

export function needsTriggerSession(
  triggers: TriggersFile["triggers"],
): boolean {
  return triggers.some((t) => Boolean(t.prompt) || Boolean(t.session));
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

export function selectMatchingTriggers(
  args: PromptTriggerSelection,
): TriggersFile["triggers"] {
  const triggerParam = args.routeParams?.trigger;
  return args.triggers.filter((t) => {
    if (t.provider !== args.providerId) return false;
    if (!args.matchedKindNames.includes(t.kind)) return false;
    if (triggerParam !== undefined && t.name !== triggerParam) return false;
    return true;
  });
}

export function selectPromptTriggers(
  args: PromptTriggerSelection,
): TriggersFile["triggers"] {
  return selectMatchingTriggers(args).filter((t) => Boolean(t.prompt));
}

/**
 * Upsert (create / resume / wait for settle) the session a webhook targets,
 * once per request. Rejection is a 409 and never throws; the reject notice
 * lands on the session as a `trigger` frame when a record exists.
 *
 * `?session=` pins that name: stopped/failed stays 409. Unpinned dead names
 * take a live NATO sibling of the canonical name, or allocate one.
 */
export async function resolveTriggerSession(args: {
  agent: string;
  sessionName: string;
  workdir?: WorkdirSpec;
  pinned?: boolean;
  deps: PromptDeps;
}): Promise<ResolvedTriggerSession> {
  const { store } = args.deps;
  const canonical = args.sessionName;

  if (args.pinned) {
    const existing = store.getByName(canonical);
    if (existing) return settleTriggerSession(existing, args.deps);
    return createTriggerSession(args, canonical);
  }

  const exact = store.getByName(canonical);
  if (exact && !isDead(exact)) {
    return settleTriggerSession(exact, args.deps);
  }
  const sibling = pickNatoLive(store, canonical);
  if (sibling) return settleTriggerSession(sibling, args.deps);
  const taken = store.list().map((s) => s.name).filter((n): n is string => Boolean(n));
  return createTriggerSession(args, allocateFromBase(canonical, taken));
}

const LIVE_STATUSES = new Set(["running", "idle", "creating", "suspended"]);

function isDead(session: SessionRecord): boolean {
  return session.status === "stopped" || session.status === "failed";
}

function pickNatoLive(
  store: SessionStore,
  canonical: string,
): SessionRecord | undefined {
  const live = store
    .list()
    .filter(
      (session) =>
        LIVE_STATUSES.has(session.status) &&
        Boolean(session.name) &&
        isNatoSibling(canonical, session.name!),
    );
  live.sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
  return live[0];
}

async function settleTriggerSession(
  existing: SessionRecord,
  deps: PromptDeps,
): Promise<ResolvedTriggerSession> {
  const { store } = deps;
  if (existing.status === "stopped" || existing.status === "failed") {
    return rejectTriggerSession(deps, existing, `is ${existing.status}`);
  }
  let session = existing;
  if (session.status === "creating") {
    session = await store.whenSettled(existing.id);
  }
  if (session.status === "suspended" || session.status === "idle") {
    session = await store.resume(session.id);
  }
  if (session.status === "stopped" || session.status === "failed") {
    return rejectTriggerSession(deps, session, `settled to ${session.status}`);
  }
  return { status: 202, session };
}

async function createTriggerSession(
  args: {
    agent: string;
    workdir?: WorkdirSpec;
    deps: PromptDeps;
  },
  name: string | undefined,
): Promise<ResolvedTriggerSession> {
  const record = args.deps.store.beginCreate({
    ...(name ? { name } : {}),
    image: args.agent,
    agent: args.agent,
    backend: "nix",
    workdir: args.workdir,
  });
  const session = await args.deps.store.runCreate(record.id);
  if (session.status === "failed") {
    return rejectTriggerSession(
      args.deps,
      session,
      `failed to create: ${session.error ?? ""}`,
    );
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
  }).catch((err) => {
    const failed =
      `trigger prompt failed session=${session.name ?? session.id} ` +
      `${err instanceof Error ? err.message : String(err)}`;
    runtimeLog(failed);
    appendTriggerFrame(deps, session.id, `${failed}\n`);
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
