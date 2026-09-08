import { describe, expect, test } from "bun:test";
import { createLiveTransfer } from "../../src/lib/transfer-live.ts";
import { createTransfer, setUnit } from "../../src/lib/transfer.ts";

describe("createLiveTransfer", () => {
  test("rewrites a TTY frame in place", () => {
    const writes: string[] = [];
    const live = createLiveTransfer({
      tty: true,
      write: (text) => {
        writes.push(text);
      },
    });
    let state = createTransfer("pull", "demo", ["git", "shell"]);
    live.update(state);
    state = setUnit(state, "git", { status: "done", sizeBytes: 1024 });
    live.update(state);
    live.finish(state);
    expect(writes[0]).toContain("pull demo");
    expect(writes[1]).toContain("\x1b[");
    expect(writes.some((w) => w.includes("git") && w.includes("✓"))).toBe(true);
  });

  test("ticks the spinner while a unit is pulling", () => {
    const writes: string[] = [];
    let tick: (() => void) | undefined;
    const live = createLiveTransfer({
      tty: true,
      write: (text) => {
        writes.push(text);
      },
      schedule: (cb) => {
        tick = cb;
        return () => {
          tick = undefined;
        };
      },
    });
    let state = createTransfer("pull", "demo", ["git"]);
    state = setUnit(state, "git", { status: "pushing", sizeBytes: 1024 });
    live.update(state);
    expect(writes.at(-1)).toContain("⠋");
    tick!();
    expect(writes.at(-1)).toContain("⠙");
    state = setUnit(state, "git", { status: "done", sizeBytes: 1024 });
    live.update(state);
    expect(tick).toBeUndefined();
    live.finish(state);
  });

  test("prints one line per change when not a TTY", () => {
    const writes: string[] = [];
    const live = createLiveTransfer({
      tty: false,
      write: (text) => {
        writes.push(text);
      },
    });
    let state = createTransfer("push", "demo", ["git"]);
    live.update(state);
    live.update(state);
    state = setUnit(state, "git", { status: "done", sizeBytes: 2048 });
    live.update(state);
    expect(writes).toEqual([
      "push demo  0 pushed · 0 building · 1 total\n",
      "push demo  1 pushed · 0 building · 1 total  ·  2 KiB\n",
    ]);
  });
});
