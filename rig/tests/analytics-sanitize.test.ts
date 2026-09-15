import { describe, expect, test } from "bun:test";
import {
  ANALYTICS_CATALOG_VERSION,
  type AnalyticsEvent,
  buildAgentPullCompleted,
  buildCliCommandCompleted,
  buildRuntimeConnected,
  buildSessionCompleted,
  buildSessionCreated,
  buildSessionStarted,
  serializeAnalyticsEvent,
} from "../src/lib/analytics-types.ts";

const UUID_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const ISO_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;

const ANONYMOUS_ID = "00000000-0000-4000-8000-000000000001";

function expectEventShell(event: AnalyticsEvent): void {
  expect(Object.keys(event).sort()).toEqual([
    "anonymousId",
    "catalogVersion",
    "eventId",
    "name",
    "properties",
    "timestamp",
  ]);
  expect(event.catalogVersion).toBe(ANALYTICS_CATALOG_VERSION);
  expect(event.eventId).toMatch(UUID_RE);
  expect(event.timestamp).toMatch(ISO_RE);
}

describe("analytics event contract", () => {
  test("cli.command.completed has documented fields and serializes to one JSON object", () => {
    const event = buildCliCommandCompleted({
      anonymousId: ANONYMOUS_ID,
      command: "session create",
      exitCode: 0,
      durationMs: 1200,
      cliVersion: "0.4.19",
      os: "linux",
      arch: "x64",
    });

    expectEventShell(event);
    expect(event.name).toBe("cli.command.completed");
    expect(event.properties).toEqual({
      command: "session create",
      exitCode: 0,
      durationMs: 1200,
      cliVersion: "0.4.19",
      os: "linux",
      arch: "x64",
    });

    const json = serializeAnalyticsEvent(event);
    expect(() => JSON.parse(json)).not.toThrow();
    const parsed = JSON.parse(json) as AnalyticsEvent;
    expect(parsed).toEqual(event);
    expect(json.split("\n").filter((line) => line.trim().length > 0)).toHaveLength(1);
  });

  test("agent.pull.completed records pull metrics without free-form data", () => {
    const event = buildAgentPullCompleted({
      anonymousId: ANONYMOUS_ID,
      name: "deepwriter",
      kind: "agent",
      tag: "latest",
      result: "success",
      bytes: 42_000,
      errorCategory: "none",
      durationMs: 3500,
    });

    expectEventShell(event);
    expect(event.name).toBe("agent.pull.completed");
    expect(event.properties).toEqual({
      name: "deepwriter",
      kind: "agent",
      tag: "latest",
      result: "success",
      bytes: 42_000,
      errorCategory: "none",
      durationMs: 3500,
    });
  });

  test("session.created records launch duration and runtime metadata", () => {
    const event = buildSessionCreated({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      runtimeVersion: "0.4.19",
      result: "success",
      errorCategory: "none",
      launchDurationMs: 8000,
    });

    expectEventShell(event);
    expect(event.name).toBe("session.created");
    expect(event.properties.launchDurationMs).toBe(8000);
  });

  test("session.started records create-to-running duration", () => {
    const event = buildSessionStarted({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      runtimeVersion: "0.4.19",
      result: "success",
      startDurationMs: 2500,
    });

    expectEventShell(event);
    expect(event.name).toBe("session.started");
    expect(event.properties.startDurationMs).toBe(2500);
  });

  test("session.completed records aggregate prompt/response metrics and runtime location", () => {
    const event = buildSessionCompleted({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      runtimeVersion: "0.4.19",
      runtimeLocation: "remote",
      status: "stopped",
      runDurationMs: 120_000,
      promptCount: 3,
      responseCount: 3,
      promptToFirstResponseDurationMs: 900,
      responseDurationMs: 45_000,
      idleDurationMs: 12_000,
    });

    expectEventShell(event);
    expect(event.name).toBe("session.completed");
    expect(event.properties).toEqual({
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      runtimeVersion: "0.4.19",
      runtimeLocation: "remote",
      status: "stopped",
      runDurationMs: 120_000,
      promptCount: 3,
      responseCount: 3,
      promptToFirstResponseDurationMs: 900,
      responseDurationMs: 45_000,
      idleDurationMs: 12_000,
    });
  });

  test("runtime.connected records category without full URL", () => {
    const event = buildRuntimeConnected({
      anonymousId: ANONYMOUS_ID,
      runtimeCategory: "hosted",
      runtimeVersion: "0.4.19",
      backend: "nix",
    });

    expectEventShell(event);
    expect(event.name).toBe("runtime.connected");
    expect(event.properties).toEqual({
      runtimeCategory: "hosted",
      runtimeVersion: "0.4.19",
      backend: "nix",
    });
  });
});
