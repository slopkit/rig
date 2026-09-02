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

  test("renders a layer list for a TTY", () => {
    let state = createTransfer("pull", "deepwriter@latest", ["git", "shell"]);
    state = setUnit(state, "git", { status: "done", sizeBytes: 10 * 1024 * 1024 });
    state = setUnit(state, "shell", { status: "building" });
    const frame = renderTransferTui(state);
    expect(frame).toContain("pull deepwriter@latest");
    expect(frame).toContain("✓ git");
    expect(frame).toContain("10 MiB");
    expect(frame).toContain("◐ shell");
    expect(frame).toContain("1 pushed · 1 building · 2 total");
  });
});
