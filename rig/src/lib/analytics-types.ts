import { randomUUID } from "node:crypto";
import {
  sanitizeAgentRef,
  sanitizeBackend,
  sanitizeRuntimeLocation,
  sanitizeRuntimeUrl,
  sanitizeSessionStatus,
  sanitizeTriggerToken,
  sanitizeVersion,
} from "./analytics-sanitize.ts";

export const ANALYTICS_CATALOG_VERSION = "1.0.0";

export const ANALYTICS_METRICS = {
  cliDurationMs: "rig.cli.duration_ms",
  pullDurationMs: "rig.pull.duration_ms",
  pullBytes: "rig.pull.bytes",
  sessionLaunchDurationMs: "rig.session.launch_duration_ms",
  sessionRunDurationMs: "rig.session.run_duration_ms",
  runtimeRequestDurationMs: "rig.runtime.request_duration_ms",
  sessionPromptCount: "rig.session.prompt_count",
  sessionResponseCount: "rig.session.response_count",
  sessionPromptToFirstResponseDurationMs:
    "rig.session.prompt_to_first_response_duration_ms",
  sessionResponseDurationMs: "rig.session.response_duration_ms",
  sessionIdleDurationMs: "rig.session.idle_duration_ms",
  sessionCount: "rig.session.count",
  pullCount: "rig.pull.count",
  cliCommandCount: "rig.cli.command_count",
  sessionFailureCount: "rig.session.failure_count",
  pullFailureCount: "rig.pull.failure_count",
  sessionTurnCount: "rig.session.turn_count",
  sessionSuspendCount: "rig.session.suspend_count",
  sessionResumeCount: "rig.session.resume_count",
  triggerCount: "rig.trigger.count",
  triggerFailureCount: "rig.trigger.failure_count",
  publishCount: "rig.publish.count",
  publishDurationMs: "rig.publish.duration_ms",
  publishFailureCount: "rig.publish.failure_count",
  buildCount: "rig.build.count",
  buildDurationMs: "rig.build.duration_ms",
  buildFailureCount: "rig.build.failure_count",
} as const;

export type AnalyticsMetricName =
  (typeof ANALYTICS_METRICS)[keyof typeof ANALYTICS_METRICS];

export const ANALYTICS_COMMAND_PATHS = [
  "agent list",
  "agent remove",
  "attach",
  "build",
  "card serve",
  "config analytics",
  "help",
  "inspect",
  "layer list",
  "layer remove",
  "list-agents",
  "list-layers",
  "nuke",
  "publish",
  "pull",
  "push",
  "runtime list",
  "runtime login",
  "runtime restart",
  "runtime start",
  "runtime status",
  "runtime stop",
  "runtime switch",
  "secrets",
  "session create",
  "session get",
  "session list",
  "session resume",
  "session suspend",
  "shell",
  "stack",
  "update",
  "version",
] as const;

export type AnalyticsCommandPath = (typeof ANALYTICS_COMMAND_PATHS)[number];

export type AnalyticsEventName =
  | "cli.command.completed"
  | "agent.pull.completed"
  | "agent.publish.completed"
  | "agent.build.completed"
  | "session.created"
  | "session.started"
  | "session.completed"
  | "session.turn.completed"
  | "session.suspended"
  | "session.resumed"
  | "trigger.handled"
  | "runtime.connected";

export type AnalyticsPropertyValue =
  | string
  | number
  | boolean
  | null
  | AnalyticsProperties
  | AnalyticsPropertyValue[];

export type AnalyticsProperties = {
  [key: string]: AnalyticsPropertyValue;
};

export type AnalyticsEvent = {
  eventId: string;
  anonymousId: string;
  name: AnalyticsEventName;
  catalogVersion: string;
  timestamp: string;
  properties: AnalyticsProperties;
};

export type AnalyticsCommandResult = {
  command: AnalyticsCommandPath;
  exitCode: number;
  durationMs: number;
  cliVersion: string;
  os: string;
  arch: string;
};

export type AnalyticsResult = "success" | "failure";

export type AnalyticsErrorCategory =
  | "none"
  | "not_found"
  | "permission_denied"
  | "network"
  | "timeout"
  | "invalid_input"
  | "internal"
  | "unknown";

export type AgentKind = "agent" | "layer";

export type RuntimeLocation = "local" | "remote" | "hosted" | "unknown";

export type CliCommandCompletedInput = Omit<AnalyticsCommandResult, "command"> & {
  anonymousId: string;
  command: string;
};

export type CommandLifecycleInput = Omit<AnalyticsCommandResult, "command"> & {
  anonymousId: string;
  args: string[];
};

export type AgentPullCompletedInput = {
  anonymousId: string;
  name: string;
  kind: AgentKind;
  tag: string;
  result: AnalyticsResult;
  bytes?: number;
  errorCategory: AnalyticsErrorCategory;
  durationMs: number;
};

export type SessionCreatedInput = {
  anonymousId: string;
  agentName: string;
  agentTag: string;
  backend: string;
  runtimeVersion: string;
  result: AnalyticsResult;
  errorCategory: AnalyticsErrorCategory;
  launchDurationMs: number;
};

export type SessionStartedInput = {
  anonymousId: string;
  agentName: string;
  agentTag: string;
  backend: string;
  runtimeVersion: string;
  result: AnalyticsResult;
  startDurationMs: number;
};

export type SessionCompletedInput = {
  anonymousId: string;
  agentName: string;
  agentTag: string;
  backend: string;
  runtimeVersion: string;
  runtimeLocation: string;
  status: string;
  runDurationMs: number;
  promptCount: number;
  responseCount: number;
  promptToFirstResponseDurationMs: number;
  responseDurationMs: number;
  idleDurationMs: number;
};

export type RuntimeConnectedInput = {
  anonymousId: string;
  runtimeCategory: string;
  runtimeUrl?: string;
  runtimeVersion: string;
  backend?: string;
  durationMs?: number;
};

export type SessionTurnCompletedInput = {
  anonymousId: string;
  agentName: string;
  agentTag: string;
  backend: string;
  result: AnalyticsResult;
  promptCount: number;
  responseCount: number;
  promptToFirstResponseDurationMs: number;
  responseDurationMs: number;
};

export type SessionSuspendedInput = {
  anonymousId: string;
  agentName: string;
  agentTag: string;
  backend: string;
  runtimeVersion: string;
};

export type SessionResumedInput = SessionSuspendedInput;

export type TriggerHandledInput = {
  anonymousId: string;
  provider: string;
  kind: string;
  result: AnalyticsResult;
  errorCategory: AnalyticsErrorCategory;
};

export type AgentPublishCompletedInput = {
  anonymousId: string;
  name: string;
  kind: AgentKind;
  tag: string;
  result: AnalyticsResult;
  errorCategory: AnalyticsErrorCategory;
  durationMs: number;
};

export type AgentBuildCompletedInput = {
  anonymousId: string;
  name: string;
  tag: string;
  result: AnalyticsResult;
  errorCategory: AnalyticsErrorCategory;
  durationMs: number;
};

export type AnalyticsMetricPoint = {
  name: string;
  value: number;
  unit: string;
  attributes: AnalyticsProperties;
  time: string;
  messageId: string;
};

const METRIC_NAME_SET = new Set<string>(Object.values(ANALYTICS_METRICS));

export function metricUnit(name: string): string {
  if (name.endsWith("_ms")) return "ms";
  if (name.endsWith("bytes")) return "bytes";
  return "count";
}

export function metricsFromEvent(event: AnalyticsEvent): AnalyticsMetricPoint[] {
  const attributes: AnalyticsProperties = {};
  for (const [key, value] of Object.entries(event.properties)) {
    if (!METRIC_NAME_SET.has(key)) attributes[key] = value;
  }
  const points: AnalyticsMetricPoint[] = [];
  for (const [key, value] of Object.entries(event.properties)) {
    if (!METRIC_NAME_SET.has(key) || typeof value !== "number" || !Number.isFinite(value)) {
      continue;
    }
    points.push({
      name: key,
      value,
      unit: metricUnit(key),
      attributes,
      time: event.timestamp,
      messageId: `${event.eventId}:${key}`,
    });
  }
  return points;
}

const ANALYTICS_UUID_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

export class AnalyticsContractError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "AnalyticsContractError";
  }
}

export function nonNegativeInt(value: number, field: string): number {
  if (!Number.isFinite(value)) {
    throw new AnalyticsContractError(`${field} must be finite`);
  }
  if (!Number.isInteger(value)) {
    throw new AnalyticsContractError(`${field} must be an integer`);
  }
  if (value < 0) {
    throw new AnalyticsContractError(`${field} must be non-negative`);
  }
  return value;
}

export function validateAnonymousId(anonymousId: string): string {
  if (!ANALYTICS_UUID_RE.test(anonymousId)) {
    throw new AnalyticsContractError("anonymousId must be a UUID");
  }
  return anonymousId;
}

export function normalizeCommandPath(command: string): AnalyticsCommandPath {
  const normalized = command.trim().replace(/\s+/g, " ");
  if (normalized.includes("--")) {
    throw new AnalyticsContractError("command must not contain flags");
  }
  if (
    /(?:^|\s)(?:https?:|s3:|\/|\.\.)/.test(normalized) ||
    /(?:^|\s)[A-Za-z]:\\/.test(normalized)
  ) {
    throw new AnalyticsContractError("command contains prohibited content");
  }
  if (!(ANALYTICS_COMMAND_PATHS as readonly string[]).includes(normalized)) {
    throw new AnalyticsContractError("command is not an allowed analytics path");
  }
  return normalized as AnalyticsCommandPath;
}

function pullFailureCount(result: AnalyticsResult): number {
  return result === "failure" ? 1 : 0;
}

function sessionFailureCount(result: AnalyticsResult | string): number {
  if (result === "failure" || result === "failed") return 1;
  return 0;
}

export function createAnalyticsEventForBuilder(
  anonymousId: string,
  name: AnalyticsEventName,
  properties: AnalyticsProperties,
): AnalyticsEvent {
  return {
    eventId: randomUUID(),
    anonymousId: validateAnonymousId(anonymousId),
    name,
    catalogVersion: ANALYTICS_CATALOG_VERSION,
    timestamp: new Date().toISOString(),
    properties,
  };
}

export function buildCliCommandCompleted(
  input: CliCommandCompletedInput,
): AnalyticsEvent {
  const durationMs = nonNegativeInt(input.durationMs, "durationMs");
  return createAnalyticsEventForBuilder(input.anonymousId, "cli.command.completed", {
    command: normalizeCommandPath(input.command),
    exitCode: input.exitCode,
    durationMs,
    cliVersion: sanitizeVersion(input.cliVersion),
    os: input.os,
    arch: input.arch,
    [ANALYTICS_METRICS.cliCommandCount]: 1,
    [ANALYTICS_METRICS.cliDurationMs]: durationMs,
  });
}

export function buildAgentPullCompleted(
  input: AgentPullCompletedInput,
): AnalyticsEvent {
  const ref = sanitizeAgentRef(`${input.name}@${input.tag}`);
  if (!ref || ref.name !== input.name || ref.tag !== input.tag) {
    throw new AnalyticsContractError("agent reference is not safe");
  }
  const durationMs = nonNegativeInt(input.durationMs, "durationMs");
  const properties: AnalyticsProperties = {
    name: ref.name,
    kind: input.kind,
    tag: ref.tag,
    result: input.result,
    errorCategory: input.errorCategory,
    durationMs,
    [ANALYTICS_METRICS.pullCount]: 1,
    [ANALYTICS_METRICS.pullDurationMs]: durationMs,
    [ANALYTICS_METRICS.pullFailureCount]: pullFailureCount(input.result),
  };
  if (input.bytes != null) {
    const bytes = nonNegativeInt(input.bytes, "bytes");
    properties.bytes = bytes;
    properties[ANALYTICS_METRICS.pullBytes] = bytes;
  }
  return createAnalyticsEventForBuilder(input.anonymousId, "agent.pull.completed", properties);
}

export function buildSessionCreated(input: SessionCreatedInput): AnalyticsEvent {
  const ref = sanitizeAgentRef(`${input.agentName}@${input.agentTag}`);
  if (!ref || ref.name !== input.agentName || ref.tag !== input.agentTag) {
    throw new AnalyticsContractError("agent reference is not safe");
  }
  const launchDurationMs = nonNegativeInt(input.launchDurationMs, "launchDurationMs");
  return createAnalyticsEventForBuilder(input.anonymousId, "session.created", {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: sanitizeBackend(input.backend),
    runtimeVersion: sanitizeVersion(input.runtimeVersion),
    result: input.result,
    errorCategory: input.errorCategory,
    launchDurationMs,
    [ANALYTICS_METRICS.sessionCount]: 1,
    [ANALYTICS_METRICS.sessionLaunchDurationMs]: launchDurationMs,
    [ANALYTICS_METRICS.sessionFailureCount]: pullFailureCount(input.result),
  });
}

export function buildSessionStarted(input: SessionStartedInput): AnalyticsEvent {
  const ref = sanitizeAgentRef(`${input.agentName}@${input.agentTag}`);
  if (!ref || ref.name !== input.agentName || ref.tag !== input.agentTag) {
    throw new AnalyticsContractError("agent reference is not safe");
  }
  const startDurationMs = nonNegativeInt(input.startDurationMs, "startDurationMs");
  return createAnalyticsEventForBuilder(input.anonymousId, "session.started", {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: sanitizeBackend(input.backend),
    runtimeVersion: sanitizeVersion(input.runtimeVersion),
    result: input.result,
    startDurationMs,
    [ANALYTICS_METRICS.sessionCount]: 1,
    [ANALYTICS_METRICS.sessionFailureCount]: pullFailureCount(input.result),
  });
}

export function buildSessionCompleted(
  input: SessionCompletedInput,
): AnalyticsEvent {
  const ref = sanitizeAgentRef(`${input.agentName}@${input.agentTag}`);
  if (!ref || ref.name !== input.agentName || ref.tag !== input.agentTag) {
    throw new AnalyticsContractError("agent reference is not safe");
  }
  const runDurationMs = nonNegativeInt(input.runDurationMs, "runDurationMs");
  const promptCount = nonNegativeInt(input.promptCount, "promptCount");
  const responseCount = nonNegativeInt(input.responseCount, "responseCount");
  const promptToFirstResponseDurationMs = nonNegativeInt(
    input.promptToFirstResponseDurationMs,
    "promptToFirstResponseDurationMs",
  );
  const responseDurationMs = nonNegativeInt(
    input.responseDurationMs,
    "responseDurationMs",
  );
  const idleDurationMs = nonNegativeInt(input.idleDurationMs, "idleDurationMs");
  return createAnalyticsEventForBuilder(input.anonymousId, "session.completed", {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: sanitizeBackend(input.backend),
    runtimeVersion: sanitizeVersion(input.runtimeVersion),
    runtimeLocation: sanitizeRuntimeLocation(input.runtimeLocation),
    status: sanitizeSessionStatus(input.status),
    runDurationMs,
    promptCount,
    responseCount,
    promptToFirstResponseDurationMs,
    responseDurationMs,
    idleDurationMs,
    [ANALYTICS_METRICS.sessionCount]: 1,
    [ANALYTICS_METRICS.sessionRunDurationMs]: runDurationMs,
    [ANALYTICS_METRICS.sessionPromptCount]: promptCount,
    [ANALYTICS_METRICS.sessionResponseCount]: responseCount,
    [ANALYTICS_METRICS.sessionPromptToFirstResponseDurationMs]:
      promptToFirstResponseDurationMs,
    [ANALYTICS_METRICS.sessionResponseDurationMs]: responseDurationMs,
    [ANALYTICS_METRICS.sessionIdleDurationMs]: idleDurationMs,
    [ANALYTICS_METRICS.sessionFailureCount]: sessionFailureCount(input.status),
  });
}

export function buildRuntimeConnected(
  input: RuntimeConnectedInput,
): AnalyticsEvent {
  const runtimeCategory =
    sanitizeRuntimeUrl(input.runtimeUrl) ??
    sanitizeRuntimeLocation(input.runtimeCategory);
  const properties: AnalyticsProperties = {
    runtimeCategory,
    runtimeVersion: sanitizeVersion(input.runtimeVersion),
  };
  if (input.backend != null) {
    properties.backend = sanitizeBackend(input.backend);
  }
  if (input.durationMs != null) {
    const durationMs = nonNegativeInt(input.durationMs, "durationMs");
    properties.durationMs = durationMs;
    properties[ANALYTICS_METRICS.runtimeRequestDurationMs] = durationMs;
  }
  return createAnalyticsEventForBuilder(input.anonymousId, "runtime.connected", properties);
}

function requireSafeAgentRef(name: string, tag: string): { name: string; tag: string } {
  const ref = sanitizeAgentRef(`${name}@${tag}`);
  if (!ref || ref.name !== name || ref.tag !== tag) {
    throw new AnalyticsContractError("agent reference is not safe");
  }
  return ref;
}

export function buildSessionTurnCompleted(
  input: SessionTurnCompletedInput,
): AnalyticsEvent {
  const ref = requireSafeAgentRef(input.agentName, input.agentTag);
  const promptCount = nonNegativeInt(input.promptCount, "promptCount");
  const responseCount = nonNegativeInt(input.responseCount, "responseCount");
  const promptToFirstResponseDurationMs = nonNegativeInt(
    input.promptToFirstResponseDurationMs,
    "promptToFirstResponseDurationMs",
  );
  const responseDurationMs = nonNegativeInt(
    input.responseDurationMs,
    "responseDurationMs",
  );
  return createAnalyticsEventForBuilder(input.anonymousId, "session.turn.completed", {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: sanitizeBackend(input.backend),
    result: input.result,
    promptCount,
    responseCount,
    promptToFirstResponseDurationMs,
    responseDurationMs,
    [ANALYTICS_METRICS.sessionTurnCount]: 1,
    [ANALYTICS_METRICS.sessionPromptCount]: promptCount,
    [ANALYTICS_METRICS.sessionResponseCount]: responseCount,
    [ANALYTICS_METRICS.sessionPromptToFirstResponseDurationMs]:
      promptToFirstResponseDurationMs,
    [ANALYTICS_METRICS.sessionResponseDurationMs]: responseDurationMs,
  });
}

export function buildSessionSuspended(input: SessionSuspendedInput): AnalyticsEvent {
  const ref = requireSafeAgentRef(input.agentName, input.agentTag);
  return createAnalyticsEventForBuilder(input.anonymousId, "session.suspended", {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: sanitizeBackend(input.backend),
    runtimeVersion: sanitizeVersion(input.runtimeVersion),
    [ANALYTICS_METRICS.sessionSuspendCount]: 1,
  });
}

export function buildSessionResumed(input: SessionResumedInput): AnalyticsEvent {
  const ref = requireSafeAgentRef(input.agentName, input.agentTag);
  return createAnalyticsEventForBuilder(input.anonymousId, "session.resumed", {
    agentName: ref.name,
    agentTag: ref.tag,
    backend: sanitizeBackend(input.backend),
    runtimeVersion: sanitizeVersion(input.runtimeVersion),
    [ANALYTICS_METRICS.sessionResumeCount]: 1,
  });
}

export function buildTriggerHandled(input: TriggerHandledInput): AnalyticsEvent {
  return createAnalyticsEventForBuilder(input.anonymousId, "trigger.handled", {
    provider: sanitizeTriggerToken(input.provider),
    kind: sanitizeTriggerToken(input.kind),
    result: input.result,
    errorCategory: input.errorCategory,
    [ANALYTICS_METRICS.triggerCount]: 1,
    [ANALYTICS_METRICS.triggerFailureCount]: pullFailureCount(input.result),
  });
}

export function buildAgentPublishCompleted(
  input: AgentPublishCompletedInput,
): AnalyticsEvent {
  const ref = requireSafeAgentRef(input.name, input.tag);
  const durationMs = nonNegativeInt(input.durationMs, "durationMs");
  return createAnalyticsEventForBuilder(input.anonymousId, "agent.publish.completed", {
    name: ref.name,
    kind: input.kind,
    tag: ref.tag,
    result: input.result,
    errorCategory: input.errorCategory,
    durationMs,
    [ANALYTICS_METRICS.publishCount]: 1,
    [ANALYTICS_METRICS.publishDurationMs]: durationMs,
    [ANALYTICS_METRICS.publishFailureCount]: pullFailureCount(input.result),
  });
}

export function buildAgentBuildCompleted(
  input: AgentBuildCompletedInput,
): AnalyticsEvent {
  const ref = requireSafeAgentRef(input.name, input.tag);
  const durationMs = nonNegativeInt(input.durationMs, "durationMs");
  return createAnalyticsEventForBuilder(input.anonymousId, "agent.build.completed", {
    name: ref.name,
    tag: ref.tag,
    result: input.result,
    errorCategory: input.errorCategory,
    durationMs,
    [ANALYTICS_METRICS.buildCount]: 1,
    [ANALYTICS_METRICS.buildDurationMs]: durationMs,
    [ANALYTICS_METRICS.buildFailureCount]: pullFailureCount(input.result),
  });
}

export function serializeAnalyticsEvent(event: AnalyticsEvent): string {
  return JSON.stringify(event);
}
