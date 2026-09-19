import { describe, expect, test } from "bun:test";
import { emptyTranscriptCopy } from "../web-transcript/src/empty-transcript.ts";

describe("empty transcript copy", () => {
  test("creating points at process logs on the parent session page", () => {
    expect(
      emptyTranscriptCopy({
        wsPath: "/v1/sessions/abc/logs/ws",
        streamStatus: "Connecting…",
        sessionStatus: "creating",
        sessionName: "warming-up",
        progress: "downloading session root 120.0 MiB",
      }),
    ).toEqual({
      title: "Session is still starting",
      description: "downloading session root 120.0 MiB",
      processLogsHref: "/sessions/warming-up#process",
    });
  });

  test("does not claim there are no messages while the stream is connecting", () => {
    const copy = emptyTranscriptCopy({
      wsPath: "/v1/sessions/abc/logs/ws",
      streamStatus: "Connecting…",
      sessionStatus: "running",
      sessionName: "deepwriter-alpha",
    });
    expect(copy.title).toBe("Connecting to the session");
    expect(copy.processLogsHref).toBeUndefined();
  });

  test("surfaces a stream error instead of an empty inbox", () => {
    const copy = emptyTranscriptCopy({
      wsPath: "/v1/sessions/abc/logs/ws",
      streamStatus: "Stream error — check API token in Settings.",
      sessionStatus: "running",
      sessionName: "deepwriter-alpha",
    });
    expect(copy.title).toBe("Can't stream logs");
    expect(copy.description).toBe(
      "Stream error — check API token in Settings.",
    );
  });

  test("idle live stream still uses the empty inbox copy", () => {
    expect(
      emptyTranscriptCopy({
        wsPath: "/v1/sessions/abc/logs/ws",
        streamStatus: "Streaming live.",
        sessionStatus: "running",
        sessionName: "deepwriter-alpha",
      }),
    ).toEqual({
      title: "No messages yet",
      description: "Session transcript appears here when the agent runs.",
    });
  });

  test("App opens process logs on the parent with target=_parent", async () => {
    const src = await Bun.file(
      new URL("../web-transcript/src/App.tsx", import.meta.url),
    ).text();
    expect(src).toContain('target="_parent"');
    expect(src).toContain("empty.processLogsHref");
  });

  test("App does not open the logs socket without a valid token", async () => {
    const src = await Bun.file(
      new URL("../web-transcript/src/App.tsx", import.meta.url),
    ).text();
    expect(src).toContain('token !== "valid"');
    expect(src).toContain("openLogsWebSocket");
  });
});
