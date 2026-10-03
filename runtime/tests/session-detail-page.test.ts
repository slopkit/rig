import { describe, expect, test } from "bun:test";
import { renderSessionDetailPage } from "../src/web/page.ts";

function detailPage(status = "running") {
  return renderSessionDetailPage({
    name: "warming-up",
    id: "sess-1",
    status,
    agent: "deepwriter",
    avatarSrc: "/avatars/deepwriter.svg",
    imageHtml: "deepwriter",
    uptime: "1s",
    logsWsPath: "/v1/sessions/sess-1/logs/ws",
    tokenState: "missing",
    ...(status === "creating"
      ? { progress: "downloading session root 120.0 MiB" }
      : {}),
  });
}

describe("session detail page", () => {
  test("creating session tells the transcript and honors #process", () => {
    const html = detailPage("creating");
    expect(html).toContain("status=creating");
    expect(html).toContain("name=warming-up");
    expect(html).toMatch(/progress=downloading[+%]session/);
    expect(html).toContain('http-equiv="refresh"');
    expect(html).toContain('location.hash === "#process"');
  });

  test("Process pane ships four enabled category chips", () => {
    const html = detailPage();
    for (const category of ["runtime", "harness", "service", "trigger"]) {
      expect(html).toContain(
        `data-category-chip="${category}" aria-pressed="true"`,
      );
    }
    expect(html).toContain('id="process-toolbar"');
    expect(html).toContain("data-category-chip");
  });

  test("every Process frame renders a timestamp, a label and a category", () => {
    const html = detailPage();
    expect(html).toContain('"log-frame-time"');
    expect(html).toContain('"log-frame-cat"');
    expect(html).toContain('line.setAttribute("data-category", category)');
    expect(html).toContain('frame.category || "runtime"');
    // One timestamp for the whole frame, not one per embedded newline.
    expect(html).toContain("frameTime(frame.at)");
  });

  test("the category label shows only while several chips are selected", () => {
    const html = detailPage();
    expect(html).toContain('.log-frame-cat { display: none;');
    expect(html).toContain(
      '.log-pane.multi-category .log-frame-cat { display: inline; }',
    );
    expect(html).toContain(
      'processPane?.classList.toggle("multi-category", selectedCategories.size > 1)',
    );
  });

  test("chips filter the frames already in the DOM", () => {
    const html = detailPage();
    expect(html).toContain("function applyCategoryFilter()");
    expect(html).toContain(
      'frame.style.display = selectedCategories.has(frame.getAttribute("data-category")) ? "" : "none"',
    );
  });

  test("session pane is a slopkit-chat element wired to the ACP socket", () => {
    const html = detailPage("running");
    expect(html).toContain("<slopkit-chat");
    expect(html).toContain('id="pane-session"');
    expect(html).toContain("https://ui.slopkit.dev/chat/elements.js");
    expect(html).toContain("https://ui.slopkit.dev/chat/transport.js");
    expect(html).toContain("/v1/sessions/sess-1/acp/ws?replay=1");
    expect(html).toContain("reconnectMs");
    expect(html).not.toContain("<iframe");
  });

  test("the chat composer is disabled without a valid token", () => {
    expect(detailPage("running")).toContain('chat.setAttribute("disabled"');
  });

  test("the chat composer events forward to the prompt and stop endpoints", () => {
    const html = detailPage("running");
    expect(html).toContain('"/sessions/warming-up/prompt"');
    expect(html).toContain('"/sessions/warming-up/stop"');
    expect(html).toContain('addEventListener("prompt"');
    expect(html).toContain('addEventListener("stop"');
  });

  test("a plain transcript fallback link keeps the token state", () => {
    expect(detailPage("running")).toContain("/transcript?");
    expect(detailPage("running")).toContain("token=missing");
  });
});
