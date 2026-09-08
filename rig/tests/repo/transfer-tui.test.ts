import { describe, expect, test } from "bun:test";
import {
  createTransfer,
  formatPushBytes,
  renderTransferLine,
  renderTransferTui,
  setUnit,
  transferCounts,
} from "../../src/lib/transfer.ts";

describe("transfer TUI", () => {
  test("counts pushed, building, and total with a human size", () => {
    let state = createTransfer("push", "deepwriter@latest", ["git", "shell", "unslop"]);
    state = setUnit(state, "git", { status: "done", sizeBytes: 48 * 1024 * 1024 });
    state = setUnit(state, "shell", { status: "building" });

    expect(transferCounts(state)).toEqual({
      pushed: 1,
      building: 1,
      total: 3,
      sizeBytes: 48 * 1024 * 1024,
    });
    expect(renderTransferLine(state)).toBe(
      "push deepwriter@latest  1 pushed · 1 building · 3 total  ·  48 MiB",
    );
  });

  test("formats sizes without a trailing .0", () => {
    expect(formatPushBytes(512)).toBe("512 B");
    expect(formatPushBytes(1536)).toBe("1.5 KiB");
    expect(formatPushBytes(48 * 1024 * 1024)).toBe("48 MiB");
    expect(formatPushBytes(754 * 1024 * 1024)).toBe("754 MiB");
  });

  test("uses pulled and pulling in the pull summary line", () => {
    let state = createTransfer("pull", "deepwriter@latest", ["git", "shell"]);
    state = setUnit(state, "git", { status: "done", sizeBytes: 10 * 1024 * 1024 });
    state = setUnit(state, "shell", { status: "pushing" });
    expect(renderTransferLine(state)).toBe(
      "pull deepwriter@latest  1 pulled · 1 pulling · 2 total  ·  10 MiB",
    );
  });

  test("renders a layer list for a TTY", () => {
    let state = createTransfer("pull", "deepwriter@latest", ["git", "shell"]);
    state = setUnit(state, "git", { status: "done", sizeBytes: 10 * 1024 * 1024 });
    state = setUnit(state, "shell", { status: "building" });
    const frame = renderTransferTui(state);
    expect(frame).toContain("pull deepwriter@latest");
    expect(frame).toContain("├─ git");
    expect(frame).toContain("10 MiB");
    expect(frame).toContain("└─ shell");
    expect(frame).toContain("1 pulled · 1 pulling · 2 total");
  });

  test("animates a pulling unit with a spinner frame", () => {
    let state = createTransfer("pull", "demo", ["git"]);
    state = setUnit(state, "git", { status: "pushing" });
    expect(renderTransferTui(state, 0)).toContain("⠋");
    expect(renderTransferTui(state, 1)).toContain("⠙");
    expect(renderTransferTui(state, 0)).not.toContain("↑");
  });

  test("keeps the card size as the total while nix expected grows", () => {
    let state = createTransfer("pull", "demo", ["git"]);
    state = setUnit(state, "git", {
      status: "pushing",
      sizeBytes: 10 * 1024 * 1024,
      doneBytes: 1 * 1024 * 1024,
      expectedBytes: 2 * 1024 * 1024,
    });
    expect(renderTransferLine(state)).toBe(
      "pull demo  0 pulled · 1 pulling · 1 total  ·  1 MiB / 10 MiB",
    );
    state = setUnit(state, "git", {
      doneBytes: 3 * 1024 * 1024,
      expectedBytes: 8 * 1024 * 1024,
    });
    expect(renderTransferLine(state)).toBe(
      "pull demo  0 pulled · 1 pulling · 1 total  ·  3 MiB / 10 MiB",
    );
  });

  test("renders a download bar against the card size", () => {
    let state = createTransfer("pull", "demo", ["git"]);
    state = setUnit(state, "git", {
      status: "pushing",
      sizeBytes: 10 * 1024 * 1024,
      doneBytes: 4 * 1024 * 1024,
      expectedBytes: 20 * 1024 * 1024,
    });
    const frame = renderTransferTui(state);
    expect(frame).toContain("████░░░░░░");
    expect(frame).toContain("4 MiB / 10 MiB");
    expect(frame).not.toContain("/ 20 MiB");
  });

  test("shows a bar on a layer that only has nix expected bytes", () => {
    let state = createTransfer("pull", "demo", ["git"]);
    state = setUnit(state, "git", {
      status: "pushing",
      doneBytes: 4 * 1024 * 1024,
      expectedBytes: 10 * 1024 * 1024,
    });
    const frame = renderTransferTui(state);
    expect(frame).toContain("████░░░░░░");
    expect(frame).toContain("4 MiB / 10 MiB");
  });

  test("keeps a bar on sized layers before and after the copy", () => {
    let state = createTransfer("pull", "demo", ["git", "shell"]);
    state = setUnit(state, "git", { status: "pending", sizeBytes: 10 * 1024 * 1024 });
    state = setUnit(state, "shell", { status: "done", sizeBytes: 12 * 1024 * 1024 });
    const frame = renderTransferTui(state);
    expect(frame).toContain("░░░░░░░░░░  0 B / 10 MiB");
    expect(frame).toContain("██████████  12 MiB / 12 MiB");
    expect(frame).not.toContain("10 MiB  ·");
    expect(frame).not.toContain("12 MiB  ✓");
  });

  test("renders layers as a tree under the agent", () => {
    let state = createTransfer("pull", "deepwriter@latest", ["git", "shell", "root"]);
    state = setUnit(state, "git", { status: "done", sizeBytes: 10 * 1024 * 1024 });
    state = setUnit(state, "shell", { status: "pushing", sizeBytes: 12 * 1024 * 1024 });
    const frame = renderTransferTui(state);
    expect(frame).toBe(
      [
        "pull deepwriter@latest",
        "├─ git              ██████████  10 MiB / 10 MiB",
        "├─ shell            ░░░░░░░░░░  0 B / 12 MiB",
        "└─ root                   —  ·",
        "1 pulled · 1 pulling · 3 total  ·  22 MiB",
      ].join("\n"),
    );
  });
});
