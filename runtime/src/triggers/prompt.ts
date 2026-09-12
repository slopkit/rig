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
};

/**
 * Fan out: render + upsert + queue one prompt per matching trigger that
 * declares a `prompt`. `:trigger` route params (when present) narrow to one
 * trigger name. Returns `{ status, session? }` for the webhook response.
 *
 * The upsert (create / resume / whenSettled) is awaited; the harness run
 * itself is fire-and-forget (queued per session id) so a slow model does not
 * block the 202.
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
}): Promise<PromptDeliveryResult> {
  const targets = selectPromptTriggers(args);
  if (targets.length === 0) return { status: 202 };

  // Resolve the target name once. Without `?session` this is the same default
  // `session create` would pick from the image, so the documented webhook URL
  // (no query at all) keeps talking to one session instead of allocating
  // support, support-alpha, support-bravo, … per event.
  const targetName =
    args.renderCtx.query.get("session") ?? defaultSessionName(args.agent);

  let status: 202 | 409 = 202;
  let sessionName: string | undefined;

  await Promise.all(
    targets.map(async (t) => {
      const promptPath = join(args.home, t.prompt!);
      const template = existsSync(promptPath)
        ? readFileSync(promptPath, "utf8")
        : "";
      const prompt = renderTemplate(template, args.renderCtx);
      const result = await upsertAndPrompt({
        agent: args.agent,
        sessionName: targetName,
        workdir: workdirFromQuery(args.renderCtx.query),
        prompt,
        deps: args.deps,
      });
      if (result.status === 409) {
        status = 409;
        return;
      }
      if (sessionName === undefined) sessionName = result.session;
    }),
  );

  return { status, session: sessionName };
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

function selectPromptTriggers(
  args: Parameters<typeof deliverTriggerPrompts>[0],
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
 * Upsert the named session, then queue the rendered prompt through
 * `enqueueSessionWork` + `runSessionHarness`. The create / resume is awaited;
 * the harness run is fire-and-forget.
 */
async function upsertAndPrompt(args: {
  agent: string;
  sessionName: string;
  workdir?: WorkdirSpec;
  prompt: string;
  deps: PromptDeps;
}): Promise<{ status: 202 | 409; session?: string }> {
  const { store, acp, runHarness } = args.deps;
  const existing = store.getByName(args.sessionName);

  let session: SessionRecord;
  if (existing) {
    if (existing.status === "stopped" || existing.status === "failed") {
      runtimeLog(
        `trigger prompt rejected: session '${existing.name ?? existing.id}' is ${existing.status}`,
      );
      return { status: 409 };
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
      runtimeLog(
        `trigger prompt rejected: session '${session.name ?? session.id}' settled to ${session.status}`,
      );
      return { status: 409 };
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
      runtimeLog(
        `trigger prompt rejected: session '${session.name ?? session.id}' failed to create: ${session.error ?? ""}`,
      );
      return { status: 409 };
    }
  }

  const label = session.name ?? session.id;
  runtimeLog(
    `trigger prompt enqueue session=${label} promptBytes=${Buffer.byteLength(args.prompt, "utf8")}`,
  );

  // Fire-and-forget: the harness run is queued per session id so an in-flight
  // prompt on the same session runs after the current one. The 202 is
  // returned once the prompt is accepted.
  void enqueueSessionWork(session.id, async () => {
    const run = runHarness ?? runSessionHarness;
    beginSessionTurn(acp, session.id, args.prompt);
    const result = await run(session, { prompt: args.prompt }, {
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

  return { status: 202, session: session.name ?? undefined };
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
