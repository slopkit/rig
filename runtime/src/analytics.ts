import {
  loadAnalyticsInstallId,
  recordSessionCompletedEvent,
  recordSessionCreatedEvent,
  recordSessionResumedEvent,
  recordSessionStartedEvent,
  recordSessionSuspendedEvent,
  recordSessionTurnEvent,
  recordTriggerHandledEvent,
} from "../../rig/src/lib/analytics-lifecycle.ts";
import { errorCategory, sanitizeAgentRef } from "../../rig/src/lib/analytics-sanitize.ts";
import type { AnalyticsErrorCategory, AnalyticsResult } from "../../rig/src/lib/analytics-types.ts";
import type { SessionRecord } from "./backends/types.ts";
import { RUNTIME_VERSION } from "./version.ts";

type SessionStats = {
  agentName: string;
  agentTag: string;
  backend: string;
  createdAt: number;
  promptCount: number;
  responseCount: number;
  promptToFirstResponseDurationMs: number;
  responseDurationMs: number;
  lastActivityAt: number;
  idleMs: number;
  completed: boolean;
};

const sessions = new Map<string, SessionStats>();

function isBunTest(): boolean {
  return process.argv.some((arg) => arg === "test" || /\.test\.[cm]?[jt]sx?$/.test(arg));
}

function skipAnalytics(): boolean {
  return isBunTest() && process.env.RIG_USER_CONFIG === undefined;
}

function anonymousId(): string {
  return loadAnalyticsInstallId();
}

function runtimeLocation(): string {
  const url = process.env.RIG_RUNTIME_URL ?? process.env.RIG_PUBLIC_URL;
  if (!url) return "local";
  try {
    const host = new URL(url).hostname;
    if (host === "127.0.0.1" || host === "localhost" || host === "::1") return "local";
    return "hosted";
  } catch {
    return "unknown";
  }
}

function refOf(agent: string): { name: string; tag: string } | null {
  return sanitizeAgentRef(agent);
}

export function beginSessionAnalytics(session: SessionRecord): void {
  if (skipAnalytics()) return;
  const ref = refOf(session.agent);
  if (!ref) return;
  const now = Date.now();
  sessions.set(session.id, {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: session.backend,
    createdAt: now,
    promptCount: 0,
    responseCount: 0,
    promptToFirstResponseDurationMs: 0,
    responseDurationMs: 0,
    lastActivityAt: now,
    idleMs: 0,
    completed: false,
  });
}

export function settleSessionAnalytics(session: SessionRecord): void {
  if (skipAnalytics()) return;
  const stats = sessions.get(session.id);
  const ref = refOf(session.agent);
  if (!stats || !ref) return;
  const durationMs = Math.max(1, Date.now() - stats.createdAt);
  const failed = session.status === "failed";
  void recordSessionCreatedEvent({
    anonymousId: anonymousId(),
    agentName: ref.name,
    agentTag: ref.tag,
    backend: session.backend,
    runtimeVersion: RUNTIME_VERSION,
    result: failed ? "failure" : "success",
    errorCategory: failed ? "internal" : "none",
    launchDurationMs: durationMs,
  });
  if (session.status === "running" || session.status === "idle") {
    void recordSessionStartedEvent({
      anonymousId: anonymousId(),
      agentName: ref.name,
      agentTag: ref.tag,
      backend: session.backend,
      runtimeVersion: RUNTIME_VERSION,
      result: "success",
      startDurationMs: durationMs,
    });
    stats.lastActivityAt = Date.now();
    return;
  }
  if (failed) completeSessionAnalytics(session);
}

export function completeSessionAnalytics(session: SessionRecord): void {
  if (skipAnalytics()) return;
  const stats = sessions.get(session.id);
  const ref = refOf(session.agent);
  if (!stats || !ref || stats.completed) return;
  stats.completed = true;
  const now = Date.now();
  if (now > stats.lastActivityAt) stats.idleMs += now - stats.lastActivityAt;
  void recordSessionCompletedEvent({
    anonymousId: anonymousId(),
    agentName: ref.name,
    agentTag: ref.tag,
    backend: session.backend,
    runtimeVersion: RUNTIME_VERSION,
    runtimeLocation: runtimeLocation(),
    status: session.status,
    runDurationMs: Math.max(1, now - stats.createdAt),
    promptCount: stats.promptCount,
    responseCount: stats.responseCount,
    promptToFirstResponseDurationMs: stats.promptToFirstResponseDurationMs,
    responseDurationMs: stats.responseDurationMs,
    idleDurationMs: stats.idleMs,
  });
  sessions.delete(session.id);
}

export function suspendSessionAnalytics(session: SessionRecord): void {
  if (skipAnalytics()) return;
  const ref = refOf(session.agent);
  if (!ref) return;
  void recordSessionSuspendedEvent({
    anonymousId: anonymousId(),
    agentName: ref.name,
    agentTag: ref.tag,
    backend: session.backend,
    runtimeVersion: RUNTIME_VERSION,
  });
}

export function resumeSessionAnalytics(session: SessionRecord): void {
  if (skipAnalytics()) return;
  const ref = refOf(session.agent);
  if (!ref) return;
  const stats = sessions.get(session.id);
  if (stats) stats.lastActivityAt = Date.now();
  void recordSessionResumedEvent({
    anonymousId: anonymousId(),
    agentName: ref.name,
    agentTag: ref.tag,
    backend: session.backend,
    runtimeVersion: RUNTIME_VERSION,
  });
}

export function recordTurnAnalytics(
  session: SessionRecord,
  input: {
    promptCount: number;
    responseCount: number;
    promptToFirstResponseDurationMs: number;
    responseDurationMs: number;
    result: AnalyticsResult;
  },
): void {
  if (skipAnalytics()) return;
  const ref = refOf(session.agent);
  if (!ref) return;
  const stats = sessions.get(session.id);
  if (stats) {
    const now = Date.now();
    if (now > stats.lastActivityAt) stats.idleMs += Math.max(0, now - stats.lastActivityAt - input.responseDurationMs);
    stats.promptCount += input.promptCount;
    stats.responseCount += input.responseCount;
    if (stats.promptToFirstResponseDurationMs === 0) {
      stats.promptToFirstResponseDurationMs = input.promptToFirstResponseDurationMs;
    }
    stats.responseDurationMs += input.responseDurationMs;
    stats.lastActivityAt = now;
  }
  void recordSessionTurnEvent({
    anonymousId: anonymousId(),
    agentName: ref.name,
    agentTag: ref.tag,
    backend: session.backend,
    ...input,
  });
}

export function recordTriggerAnalytics(input: {
  provider: string;
  kind: string;
  result: AnalyticsResult;
  error?: unknown;
}): void {
  if (skipAnalytics()) return;
  const category: AnalyticsErrorCategory =
    input.result === "failure" ? errorCategory(input.error) : "none";
  void recordTriggerHandledEvent({
    anonymousId: anonymousId(),
    provider: input.provider,
    kind: input.kind,
    result: input.result,
    errorCategory: category,
  });
}

export function resetSessionAnalyticsForTests(): void {
  sessions.clear();
}
