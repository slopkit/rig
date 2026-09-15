import { randomUUID } from "node:crypto";

export const ANALYTICS_CATALOG_VERSION = "1.0.0";

export type AnalyticsEventName =
  | "cli.command.completed"
  | "agent.pull.completed"
  | "session.created"
  | "session.started"
  | "session.completed"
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
  command: string;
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

export type RuntimeLocation = "local" | "remote";

export type CliCommandCompletedInput = AnalyticsCommandResult & {
  anonymousId: string;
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
  runtimeLocation: RuntimeLocation;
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
  runtimeVersion: string;
  backend?: string;
};

function intMs(value: number): number {
  return Math.trunc(value);
}

function createAnalyticsEvent(
  anonymousId: string,
  name: AnalyticsEventName,
  properties: AnalyticsProperties,
): AnalyticsEvent {
  return {
    eventId: randomUUID(),
    anonymousId,
    name,
    catalogVersion: ANALYTICS_CATALOG_VERSION,
    timestamp: new Date().toISOString(),
    properties,
  };
}

export function buildCliCommandCompleted(
  input: CliCommandCompletedInput,
): AnalyticsEvent {
  return createAnalyticsEvent(input.anonymousId, "cli.command.completed", {
    command: input.command,
    exitCode: input.exitCode,
    durationMs: intMs(input.durationMs),
    cliVersion: input.cliVersion,
    os: input.os,
    arch: input.arch,
  });
}

export function buildAgentPullCompleted(
  input: AgentPullCompletedInput,
): AnalyticsEvent {
  const properties: AnalyticsProperties = {
    name: input.name,
    kind: input.kind,
    tag: input.tag,
    result: input.result,
    errorCategory: input.errorCategory,
    durationMs: intMs(input.durationMs),
  };
  if (input.bytes != null) {
    properties.bytes = intMs(input.bytes);
  }
  return createAnalyticsEvent(input.anonymousId, "agent.pull.completed", properties);
}

export function buildSessionCreated(input: SessionCreatedInput): AnalyticsEvent {
  return createAnalyticsEvent(input.anonymousId, "session.created", {
    agentName: input.agentName,
    agentTag: input.agentTag,
    backend: input.backend,
    runtimeVersion: input.runtimeVersion,
    result: input.result,
    errorCategory: input.errorCategory,
    launchDurationMs: intMs(input.launchDurationMs),
  });
}

export function buildSessionStarted(input: SessionStartedInput): AnalyticsEvent {
  return createAnalyticsEvent(input.anonymousId, "session.started", {
    agentName: input.agentName,
    agentTag: input.agentTag,
    backend: input.backend,
    runtimeVersion: input.runtimeVersion,
    result: input.result,
    startDurationMs: intMs(input.startDurationMs),
  });
}

export function buildSessionCompleted(
  input: SessionCompletedInput,
): AnalyticsEvent {
  return createAnalyticsEvent(input.anonymousId, "session.completed", {
    agentName: input.agentName,
    agentTag: input.agentTag,
    backend: input.backend,
    runtimeVersion: input.runtimeVersion,
    runtimeLocation: input.runtimeLocation,
    status: input.status,
    runDurationMs: intMs(input.runDurationMs),
    promptCount: intMs(input.promptCount),
    responseCount: intMs(input.responseCount),
    promptToFirstResponseDurationMs: intMs(input.promptToFirstResponseDurationMs),
    responseDurationMs: intMs(input.responseDurationMs),
    idleDurationMs: intMs(input.idleDurationMs),
  });
}

export function buildRuntimeConnected(
  input: RuntimeConnectedInput,
): AnalyticsEvent {
  const properties: AnalyticsProperties = {
    runtimeCategory: input.runtimeCategory,
    runtimeVersion: input.runtimeVersion,
  };
  if (input.backend != null) {
    properties.backend = input.backend;
  }
  return createAnalyticsEvent(input.anonymousId, "runtime.connected", properties);
}

export function serializeAnalyticsEvent(event: AnalyticsEvent): string {
  return JSON.stringify(event);
}
