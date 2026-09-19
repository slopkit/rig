import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir, platform, arch } from "node:os";
import { dirname, join } from "node:path";
import { recordAndDispatch, type AnalyticsClientOptions } from "./analytics-client.ts";
import { loadAnalyticsConfig } from "./analytics-config.ts";
import { buildCommandCompleted } from "./analytics-sanitize.ts";
import {
  buildAgentBuildCompleted,
  buildAgentPublishCompleted,
  buildAgentPullCompleted,
  buildRuntimeConnected,
  buildSessionCompleted,
  buildSessionCreated,
  buildSessionResumed,
  buildSessionStarted,
  buildSessionSuspended,
  buildSessionTurnCompleted,
  buildTriggerHandled,
  type AnalyticsEvent,
  type AgentBuildCompletedInput,
  type AgentPublishCompletedInput,
  type AgentPullCompletedInput,
  type RuntimeConnectedInput,
  type SessionCompletedInput,
  type SessionCreatedInput,
  type SessionResumedInput,
  type SessionStartedInput,
  type SessionSuspendedInput,
  type SessionTurnCompletedInput,
  type TriggerHandledInput,
} from "./analytics-types.ts";

export type AnalyticsLifecycleContext = {
  anonymousId: string;
  args: string[];
  cliVersion: string;
  enabled?: boolean;
  collectorCommand?: string;
  env?: Record<string, string>;
  timeoutMs?: number;
  fetchImpl?: typeof fetch;
  host?: string;
  writeKey?: string;
  record?: (event: AnalyticsEvent) => Promise<void>;
};

export function analyticsInstallIdPath(): string {
  const dataHome = process.env.XDG_DATA_HOME ?? join(homedir(), ".local", "share");
  return join(dataHome, "rig", "analytics-install-id");
}

export function loadAnalyticsInstallId(path = analyticsInstallIdPath()): string {
  try {
    const value = readFileSync(path, "utf8").trim();
    if (value) return value;
  } catch {
    // Create the id below.
  }
  const value = randomUUID();
  try {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, `${value}\n`, { mode: 0o600 });
    console.error("rig: anonymous telemetry is enabled by default.");
    console.error(
      "Collected: anonymous installation ID; sanitized command path; agent name, tag, and kind; runtime and CLI versions; OS and architecture; backend; timestamps; fixed results and error categories; byte counts; aggregate timings and counts; local or remote runtime.",
    );
    console.error(
      "Never collected: prompts or responses; source code or file contents; paths; raw arguments; environment variables; tokens or secrets; session names; registry credentials; user identity.",
    );
    console.error(
      "Disable with `rig config analytics off`. Aggregates are at https://analytics.slopkit.dev.",
    );
  } catch {
    // A read-only data directory must not prevent rig from running.
  }
  return value;
}

export async function recordOperationEvent(event: AnalyticsEvent): Promise<void> {
  try {
    if (!loadAnalyticsConfig().enabled) return;
  } catch {
    // Treat an unreadable analytics setting as enabled.
  }
  await recordAndDispatch(event);
}

function clientOptions(ctx: AnalyticsLifecycleContext): AnalyticsClientOptions {
  return {
    ...(ctx.host ? { host: ctx.host } : {}),
    ...(ctx.writeKey ? { writeKey: ctx.writeKey } : {}),
    ...(ctx.fetchImpl ? { fetchImpl: ctx.fetchImpl } : {}),
    ...(ctx.env ? { env: ctx.env } : {}),
  };
}

async function recordCommandCompletion(
  ctx: AnalyticsLifecycleContext,
  startedAt: number,
  failed: boolean,
): Promise<void> {
  try {
    const event = buildCommandCompleted({
      anonymousId: ctx.anonymousId,
      args: ctx.args,
      cliVersion: ctx.cliVersion,
      os: platform(),
      arch: arch(),
      exitCode: failed ? (process.exitCode ?? 1) : (process.exitCode ?? 0),
      durationMs: Math.max(1, Date.now() - startedAt),
    });
    if (ctx.record) {
      await ctx.record(event);
      return;
    }
    await recordAndDispatch(event, clientOptions(ctx));
  } catch {
    // Telemetry must never replace the command result.
  }
}

export async function withAnalyticsLifecycle<T>(
  ctx: AnalyticsLifecycleContext,
  run: () => Promise<T>,
): Promise<T> {
  const startedAt = Date.now();
  let failed = false;
  const enabled = ctx.enabled ?? (() => {
    try {
      return loadAnalyticsConfig().enabled;
    } catch {
      return true;
    }
  })();
  try {
    return await run();
  } catch (error) {
    failed = true;
    throw error;
  } finally {
    if (enabled) {
      await recordCommandCompletion(ctx, startedAt, failed);
    }
  }
}

export async function recordPullEvent(
  input: AgentPullCompletedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildAgentPullCompleted(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordRuntimeEvent(
  input: RuntimeConnectedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildRuntimeConnected(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordSessionCreatedEvent(
  input: SessionCreatedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildSessionCreated(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordSessionStartedEvent(
  input: SessionStartedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildSessionStarted(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordSessionCompletedEvent(
  input: SessionCompletedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildSessionCompleted(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordSessionTurnEvent(
  input: SessionTurnCompletedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildSessionTurnCompleted(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordSessionSuspendedEvent(
  input: SessionSuspendedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildSessionSuspended(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordSessionResumedEvent(
  input: SessionResumedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildSessionResumed(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordTriggerHandledEvent(
  input: TriggerHandledInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildTriggerHandled(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordPublishEvent(
  input: AgentPublishCompletedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildAgentPublishCompleted(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}

export async function recordBuildEvent(
  input: AgentBuildCompletedInput,
): Promise<void> {
  try {
    await recordOperationEvent(buildAgentBuildCompleted(input));
  } catch {
    // Invalid or unavailable operation metadata must not affect rig.
  }
}
