import { describe, expect, test } from "bun:test";
import {
  ANALYTICS_CATALOG_VERSION,
  ANALYTICS_METRICS,
  type AnalyticsEvent,
  AnalyticsContractError,
  buildAgentBuildCompleted,
  buildAgentPublishCompleted,
  buildAgentPullCompleted,
  buildCliCommandCompleted,
  buildRuntimeConnected,
  buildSessionCompleted,
  buildSessionCreated,
  buildSessionResumed,
  buildSessionStarted,
  buildSessionSuspended,
  buildSessionTurnCompleted,
  buildTriggerHandled,
  metricsFromEvent,
  normalizeCommandPath,
  nonNegativeInt,
  serializeAnalyticsEvent,
  validateAnonymousId,
} from "../src/lib/analytics-types.ts";
import {
  buildCommandCompleted,
  errorCategory,
  sanitizeAgentRef,
  sanitizeCommand,
  sanitizeRuntimeUrl,
} from "../src/lib/analytics-sanitize.ts";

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
  expect(event.anonymousId).toBe(ANONYMOUS_ID);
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
      [ANALYTICS_METRICS.cliCommandCount]: 1,
      [ANALYTICS_METRICS.cliDurationMs]: 1200,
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
      [ANALYTICS_METRICS.pullCount]: 1,
      [ANALYTICS_METRICS.pullDurationMs]: 3500,
      [ANALYTICS_METRICS.pullBytes]: 42_000,
      [ANALYTICS_METRICS.pullFailureCount]: 0,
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
    expect(event.properties[ANALYTICS_METRICS.sessionCount]).toBe(1);
    expect(event.properties[ANALYTICS_METRICS.sessionFailureCount]).toBe(0);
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
    expect(event.properties[ANALYTICS_METRICS.sessionCount]).toBe(1);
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
      [ANALYTICS_METRICS.sessionCount]: 1,
      [ANALYTICS_METRICS.sessionRunDurationMs]: 120_000,
      [ANALYTICS_METRICS.sessionPromptCount]: 3,
      [ANALYTICS_METRICS.sessionResponseCount]: 3,
      [ANALYTICS_METRICS.sessionPromptToFirstResponseDurationMs]: 900,
      [ANALYTICS_METRICS.sessionResponseDurationMs]: 45_000,
      [ANALYTICS_METRICS.sessionIdleDurationMs]: 12_000,
      [ANALYTICS_METRICS.sessionFailureCount]: 0,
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

  test("session.turn.completed records per-turn counts and timings", () => {
    const event = buildSessionTurnCompleted({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      result: "success",
      promptCount: 1,
      responseCount: 1,
      promptToFirstResponseDurationMs: 400,
      responseDurationMs: 1200,
    });

    expectEventShell(event);
    expect(event.name).toBe("session.turn.completed");
    expect(event.properties).toEqual({
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      result: "success",
      promptCount: 1,
      responseCount: 1,
      promptToFirstResponseDurationMs: 400,
      responseDurationMs: 1200,
      [ANALYTICS_METRICS.sessionTurnCount]: 1,
      [ANALYTICS_METRICS.sessionPromptCount]: 1,
      [ANALYTICS_METRICS.sessionResponseCount]: 1,
      [ANALYTICS_METRICS.sessionPromptToFirstResponseDurationMs]: 400,
      [ANALYTICS_METRICS.sessionResponseDurationMs]: 1200,
    });
  });

  test("session.suspended and session.resumed record backend without session names", () => {
    const suspended = buildSessionSuspended({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "firecracker",
      runtimeVersion: "0.4.19",
    });
    const resumed = buildSessionResumed({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "firecracker",
      runtimeVersion: "0.4.19",
    });
    expectEventShell(suspended);
    expectEventShell(resumed);
    expect(suspended.name).toBe("session.suspended");
    expect(resumed.name).toBe("session.resumed");
    expect(suspended.properties).toEqual({
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "firecracker",
      runtimeVersion: "0.4.19",
      [ANALYTICS_METRICS.sessionSuspendCount]: 1,
    });
    expect(resumed.properties).toEqual({
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "firecracker",
      runtimeVersion: "0.4.19",
      [ANALYTICS_METRICS.sessionResumeCount]: 1,
    });
  });

  test("trigger.handled records vendor kind without payload", () => {
    const event = buildTriggerHandled({
      anonymousId: ANONYMOUS_ID,
      provider: "slack",
      kind: "app_mention",
      result: "success",
      errorCategory: "none",
    });
    expectEventShell(event);
    expect(event.name).toBe("trigger.handled");
    expect(event.properties).toEqual({
      provider: "slack",
      kind: "app_mention",
      result: "success",
      errorCategory: "none",
      [ANALYTICS_METRICS.triggerCount]: 1,
      [ANALYTICS_METRICS.triggerFailureCount]: 0,
    });
  });

  test("agent.publish.completed and agent.build.completed record duration", () => {
    const published = buildAgentPublishCompleted({
      anonymousId: ANONYMOUS_ID,
      name: "deepwriter",
      kind: "agent",
      tag: "latest",
      result: "success",
      errorCategory: "none",
      durationMs: 9000,
    });
    const built = buildAgentBuildCompleted({
      anonymousId: ANONYMOUS_ID,
      name: "deepwriter",
      tag: "latest",
      result: "success",
      errorCategory: "none",
      durationMs: 4000,
    });
    expectEventShell(published);
    expectEventShell(built);
    expect(published.name).toBe("agent.publish.completed");
    expect(built.name).toBe("agent.build.completed");
    expect(published.properties[ANALYTICS_METRICS.publishCount]).toBe(1);
    expect(published.properties[ANALYTICS_METRICS.publishDurationMs]).toBe(9000);
    expect(built.properties[ANALYTICS_METRICS.buildCount]).toBe(1);
    expect(built.properties[ANALYTICS_METRICS.buildDurationMs]).toBe(4000);
  });

  test("metricsFromEvent lifts rig.* numbers into thin metric points", () => {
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
    const points = metricsFromEvent(event);
    expect(points).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          name: ANALYTICS_METRICS.pullCount,
          value: 1,
          unit: "count",
          attributes: expect.objectContaining({
            name: "deepwriter",
            kind: "agent",
            tag: "latest",
            result: "success",
          }),
        }),
        expect.objectContaining({
          name: ANALYTICS_METRICS.pullDurationMs,
          value: 3500,
          unit: "ms",
        }),
        expect.objectContaining({
          name: ANALYTICS_METRICS.pullBytes,
          value: 42_000,
          unit: "bytes",
        }),
      ]),
    );
    for (const point of points) {
      expect(point.attributes).not.toHaveProperty(ANALYTICS_METRICS.pullCount);
      expect(point.attributes).not.toHaveProperty(ANALYTICS_METRICS.pullBytes);
    }
  });
});

describe("analytics contract validation", () => {
  test("validateAnonymousId rejects non-UUID values", () => {
    expect(() => validateAnonymousId("not-a-uuid")).toThrow(AnalyticsContractError);
    expect(() => validateAnonymousId("")).toThrow(AnalyticsContractError);
    expect(validateAnonymousId(ANONYMOUS_ID)).toBe(ANONYMOUS_ID);
  });

  test("builders reject invalid anonymousId", () => {
    expect(() =>
      buildCliCommandCompleted({
        anonymousId: "bad-id",
        command: "pull",
        exitCode: 0,
        durationMs: 1,
        cliVersion: "0.4.19",
        os: "linux",
        arch: "x64",
      }),
    ).toThrow(AnalyticsContractError);
  });

  test("nonNegativeInt rejects invalid numeric inputs", () => {
    expect(nonNegativeInt(0, "durationMs")).toBe(0);
    expect(nonNegativeInt(42, "durationMs")).toBe(42);
    expect(() => nonNegativeInt(-1, "durationMs")).toThrow(AnalyticsContractError);
    expect(() => nonNegativeInt(Number.NaN, "durationMs")).toThrow(
      AnalyticsContractError,
    );
    expect(() => nonNegativeInt(Number.POSITIVE_INFINITY, "durationMs")).toThrow(
      AnalyticsContractError,
    );
    expect(() => nonNegativeInt(1.5, "durationMs")).toThrow(AnalyticsContractError);
  });

  test("builders reject invalid duration and count inputs", () => {
    expect(() =>
      buildSessionCompleted({
        anonymousId: ANONYMOUS_ID,
        agentName: "deepwriter",
        agentTag: "latest",
        backend: "nix",
        runtimeVersion: "0.4.19",
        runtimeLocation: "local",
        status: "stopped",
        runDurationMs: -1,
        promptCount: 0,
        responseCount: 0,
        promptToFirstResponseDurationMs: 0,
        responseDurationMs: 0,
        idleDurationMs: 0,
      }),
    ).toThrow(AnalyticsContractError);

    expect(() =>
      buildAgentPullCompleted({
        anonymousId: ANONYMOUS_ID,
        name: "deepwriter",
        kind: "agent",
        tag: "latest",
        result: "success",
        bytes: Number.NaN,
        errorCategory: "none",
        durationMs: 100,
      }),
    ).toThrow(AnalyticsContractError);
  });

  test("normalizeCommandPath rejects raw arguments and prohibited content", () => {
    expect(normalizeCommandPath("session create")).toBe("session create");
    expect(normalizeCommandPath("  pull  ")).toBe("pull");

    expect(() => normalizeCommandPath("session create --prompt secret")).toThrow(
      AnalyticsContractError,
    );
    expect(() =>
      normalizeCommandPath("session create deepwriter --runtime https://example.com"),
    ).toThrow(AnalyticsContractError);
    expect(() => normalizeCommandPath("pull repo.slopkit.dev/agent@latest")).toThrow(
      AnalyticsContractError,
    );
    expect(() => normalizeCommandPath("session create /tmp/workdir")).toThrow(
      AnalyticsContractError,
    );
    expect(() => normalizeCommandPath("unknown command")).toThrow(
      AnalyticsContractError,
    );
  });

  test("buildCliCommandCompleted rejects prohibited command content", () => {
    expect(() =>
      buildCliCommandCompleted({
        anonymousId: ANONYMOUS_ID,
        command: "pull deepwriter@latest",
        exitCode: 0,
        durationMs: 100,
        cliVersion: "0.4.19",
        os: "linux",
        arch: "x64",
      }),
    ).toThrow(AnalyticsContractError);
  });

  test("failure count metrics reflect failed operations", () => {
    const pull = buildAgentPullCompleted({
      anonymousId: ANONYMOUS_ID,
      name: "deepwriter",
      kind: "agent",
      tag: "latest",
      result: "failure",
      errorCategory: "network",
      durationMs: 100,
    });
    expect(pull.properties[ANALYTICS_METRICS.pullFailureCount]).toBe(1);

    const session = buildSessionCompleted({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      runtimeVersion: "0.4.19",
      runtimeLocation: "local",
      status: "failed",
      runDurationMs: 100,
      promptCount: 0,
      responseCount: 0,
      promptToFirstResponseDurationMs: 0,
      responseDurationMs: 0,
      idleDurationMs: 0,
    });
    expect(session.properties[ANALYTICS_METRICS.sessionFailureCount]).toBe(1);
  });

  test("operation builders reject unsafe agent refs", () => {
    expect(() =>
      buildAgentPullCompleted({
        anonymousId: ANONYMOUS_ID,
        name: "https://private.example/agents/secret",
        kind: "agent",
        tag: "latest",
        result: "success",
        errorCategory: "none",
        durationMs: 1,
      }),
    ).toThrow(AnalyticsContractError);
    expect(() =>
      buildSessionCreated({
        anonymousId: ANONYMOUS_ID,
        agentName: "/home/user/private",
        agentTag: "latest",
        backend: "nix",
        runtimeVersion: "0.4.19",
        result: "success",
        errorCategory: "none",
        launchDurationMs: 1,
      }),
    ).toThrow(AnalyticsContractError);
    expect(() =>
      buildSessionStarted({
        anonymousId: ANONYMOUS_ID,
        agentName: "deepwriter",
        agentTag: "private/path",
        backend: "nix",
        runtimeVersion: "0.4.19",
        result: "success",
        startDurationMs: 1,
      }),
    ).toThrow(AnalyticsContractError);
  });

  test("operation builders reject invalid timing and count values", () => {
    expect(() =>
      buildAgentPullCompleted({
        anonymousId: ANONYMOUS_ID,
        name: "deepwriter",
        kind: "agent",
        tag: "latest",
        result: "success",
        errorCategory: "none",
        durationMs: Number.POSITIVE_INFINITY,
      }),
    ).toThrow(AnalyticsContractError);
    expect(() =>
      buildSessionCreated({
        anonymousId: ANONYMOUS_ID,
        agentName: "deepwriter",
        agentTag: "latest",
        backend: "nix",
        runtimeVersion: "0.4.19",
        result: "success",
        errorCategory: "none",
        launchDurationMs: -1,
      }),
    ).toThrow(AnalyticsContractError);
    expect(() =>
      buildSessionStarted({
        anonymousId: ANONYMOUS_ID,
        agentName: "deepwriter",
        agentTag: "latest",
        backend: "nix",
        runtimeVersion: "0.4.19",
        result: "success",
        startDurationMs: 1.5,
      }),
    ).toThrow(AnalyticsContractError);
    expect(() =>
      buildSessionCompleted({
        anonymousId: ANONYMOUS_ID,
        agentName: "deepwriter",
        agentTag: "latest",
        backend: "nix",
        runtimeVersion: "0.4.19",
        runtimeLocation: "local",
        status: "stopped",
        runDurationMs: 1,
        promptCount: -1,
        responseCount: 0,
        promptToFirstResponseDurationMs: 0,
        responseDurationMs: 0,
        idleDurationMs: 0,
      }),
    ).toThrow(AnalyticsContractError);
  });

  test("operation events contain only sanitized ref and runtime fields", () => {
    const pull = buildAgentPullCompleted({
      anonymousId: ANONYMOUS_ID,
      name: "deepwriter",
      kind: "agent",
      tag: "latest",
      result: "success",
      errorCategory: "none",
      durationMs: 1,
    });
    const session = buildSessionCompleted({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "nix",
      runtimeVersion: "0.4.19",
      runtimeLocation: "https://private.example/path?token=secret",
      status: "stopped",
      runDurationMs: 1,
      promptCount: 0,
      responseCount: 0,
      promptToFirstResponseDurationMs: 0,
      responseDurationMs: 0,
      idleDurationMs: 0,
    });
    const runtime = buildRuntimeConnected({
      anonymousId: ANONYMOUS_ID,
      runtimeCategory: "https://private.example/path?token=secret",
      runtimeUrl: "https://private.example/path?token=secret",
      runtimeVersion: "0.4.19",
    });
    const serialized = JSON.stringify({ pull, session, runtime });
    const parsed = JSON.parse(serialized) as {
      pull: AnalyticsEvent;
      session: AnalyticsEvent;
      runtime: AnalyticsEvent;
    };
    expect(parsed.pull.properties.name).toBe("deepwriter");
    expect(parsed.pull.properties.tag).toBe("latest");
    expect(parsed.session.properties.runtimeLocation).toBe("unknown");
    expect(parsed.runtime.properties.runtimeCategory).toBe("remote");
    expect(
      ["local", "remote", "hosted", "unknown"],
    ).toContain(parsed.session.properties.runtimeLocation);
    expect(
      ["local", "remote", "hosted", "unknown"],
    ).toContain(parsed.runtime.properties.runtimeCategory);
    expect(parsed.session.properties).not.toHaveProperty("runtimeUrl");
    expect(parsed.runtime.properties).not.toHaveProperty("runtimeUrl");
  });

  test("runtime builder normalizes arbitrary categories", () => {
    const event = buildRuntimeConnected({
      anonymousId: ANONYMOUS_ID,
      runtimeCategory: "operator secret",
      runtimeVersion: "operator secret",
      backend: "operator secret",
    });
    expect(event.properties.runtimeCategory).toBe("unknown");
    expect(event.properties.runtimeVersion).toBe("unknown");
    expect(event.properties.backend).toBe("unknown");
    expect(JSON.stringify(event)).not.toContain("operator secret");
  });

  test("session builders normalize arbitrary backend, status, and version strings", () => {
    const created = buildSessionCreated({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "private-backend",
      runtimeVersion: "private runtime build",
      result: "failure",
      errorCategory: "unknown",
      launchDurationMs: 1,
    });
    const completed = buildSessionCompleted({
      anonymousId: ANONYMOUS_ID,
      agentName: "deepwriter",
      agentTag: "latest",
      backend: "private-backend",
      runtimeVersion: "private runtime build",
      runtimeLocation: "local",
      status: "private-status",
      runDurationMs: 1,
      promptCount: 0,
      responseCount: 0,
      promptToFirstResponseDurationMs: 0,
      responseDurationMs: 0,
      idleDurationMs: 0,
    });

    expect(created.properties.backend).toBe("unknown");
    expect(created.properties.runtimeVersion).toBe("unknown");
    expect(completed.properties.backend).toBe("unknown");
    expect(completed.properties.runtimeVersion).toBe("unknown");
    expect(completed.properties.status).toBe("unknown");
    expect(JSON.stringify({ created, completed })).not.toContain("private");
  });
});

describe("analytics sanitization", () => {
  test("keeps only an allowlisted command path", () => {
    expect(sanitizeCommand(["session", "create", "--prompt", "secret"])).toBe(
      "session create",
    );
    expect(sanitizeCommand(["pull", "https://private.example/a@latest"])).toBe("pull");
    expect(sanitizeCommand(["unknown", "--token", "secret"])).toBe("");
  });

  test("parses safe image names and tags without retaining registries", () => {
    expect(sanitizeAgentRef("https://repo.example/agents/deepwriter@latest")).toEqual({
      name: "deepwriter",
      tag: "latest",
    });
    expect(sanitizeAgentRef("repo.slopkit.dev/deepwriter:stable")).toEqual({
      name: "deepwriter",
      tag: "stable",
    });
    expect(sanitizeAgentRef("deepwriter@latest")).toEqual({
      name: "deepwriter",
      tag: "latest",
    });
    expect(sanitizeAgentRef("/tmp/workdir")).toBeNull();
  });

  test("classifies runtime URLs without returning URL content", () => {
    expect(sanitizeRuntimeUrl("https://runtime.example/session?token=secret")).toBe(
      "remote",
    );
    expect(sanitizeRuntimeUrl("https://127.0.0.1:7443")).toBe("local");
    expect(sanitizeRuntimeUrl("not a URL")).toBeNull();
  });

  test("maps errors to fixed categories", () => {
    expect(errorCategory(new DOMException("cancelled", "AbortError"))).toBe("timeout");
    expect(errorCategory({ status: 403, message: "token=secret" })).toBe(
      "permission_denied",
    );
    expect(errorCategory(new Error("private path /home/user"))).toBe("internal");
    expect(errorCategory({ message: "arbitrary error" })).toBe("unknown");
  });

  test("command event does not contain raw argv or sensitive content", () => {
    const event = buildCommandCompleted({
      anonymousId: ANONYMOUS_ID,
      args: [
        "session",
        "create",
        "--prompt",
        "prompt content",
        "--runtime",
        "https://runtime.example?token=secret",
        "--workdir-clone",
        "https://git.example/private.git",
      ],
      exitCode: 1,
      durationMs: 10,
      cliVersion: "0.4.19",
      os: "linux",
      arch: "x64",
    });
    const output = JSON.stringify(event);
    expect(output).toContain('"command":"session create"');
    expect(output).not.toContain("prompt content");
    expect(output).not.toContain("runtime.example");
    expect(output).not.toContain("private.git");
    expect(output).not.toContain("secret");
  });
});
