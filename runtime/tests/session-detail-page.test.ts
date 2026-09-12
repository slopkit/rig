import { describe, expect, test } from "bun:test";
import { renderSessionDetailPage } from "../src/web/page.ts";

describe("session detail page", () => {
  test("creating session tells the transcript and honors #process", () => {
    const html = renderSessionDetailPage({
      name: "warming-up",
      id: "sess-1",
      status: "creating",
      agent: "deepwriter",
      avatarSrc: "/avatars/deepwriter.svg",
      imageHtml: "deepwriter",
      uptime: "1s",
      logsWsPath: "/v1/sessions/sess-1/logs/ws",
      tokenState: "missing",
      progress: "downloading session root 120.0 MiB",
    });
    expect(html).toContain("status=creating");
    expect(html).toContain("name=warming-up");
    expect(html).toMatch(/progress=downloading[+%]session/);
    expect(html).toContain('http-equiv="refresh"');
    expect(html).toContain('location.hash === "#process"');
  });
});
