import { EventEmitter } from "node:events";
import { describe, expect, test } from "bun:test";
import { parseAttachResize } from "../../../runtime/src/attach-resize.ts";
import { wireAttachResize } from "../../src/lib/attach-resize.ts";

describe("wireAttachResize", () => {
  test("sends the current size immediately and again when the window changes", () => {
    const sent: unknown[] = [];
    const stdout = new EventEmitter() as EventEmitter & {
      columns: number;
      rows: number;
    };
    stdout.columns = 100;
    stdout.rows = 30;

    const stop = wireAttachResize((data) => sent.push(parseAttachResize(data)), stdout);
    expect(sent).toEqual([{ cols: 100, rows: 30 }]);

    stdout.columns = 140;
    stdout.rows = 40;
    stdout.emit("resize");
    process.emit("SIGWINCH");
    expect(sent).toEqual([
      { cols: 100, rows: 30 },
      { cols: 140, rows: 40 },
    ]);
    stop();
  });
});
