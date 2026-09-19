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

  test("transcript iframe names the parent token state", () => {
    expect(detailPage("running")).toContain("token=missing");
    const html = renderSessionDetailPage({
      name: "warming-up",
      id: "sess-1",
      status: "running",
      agent: "deepwriter",
      avatarSrc: "/avatars/deepwriter.svg",
      imageHtml: "deepwriter",
      uptime: "1s",
      logsWsPath: "/v1/sessions/sess-1/logs/ws",
      tokenState: "valid",
    });
    expect(html).toContain("token=valid");
  });

  test("running session keeps a prompt bar that cannot shrink off the viewport", () => {
    const html = detailPage("running");
    expect(html).toContain('action="/sessions/warming-up/prompt"');
    expect(html).toContain('name="prompt"');
    expect(html).toMatch(/\.prompt-bar\s*\{[^}]*flex-shrink:\s*0/);
    expect(html).toContain('accept: "application/json"');
    expect(html).toContain("evt.preventDefault()");
  });
});
