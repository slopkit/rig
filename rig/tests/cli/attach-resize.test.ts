import { EventEmitter } from "node:events";
import { describe, expect, test } from "bun:test";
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

    const stop = wireAttachResize((data) => sent.push(JSON.parse(data)), stdout);
    expect(sent).toEqual([{ type: "resize", cols: 100, rows: 30 }]);

    stdout.columns = 140;
    stdout.rows = 40;
    stdout.emit("resize");
    expect(sent).toEqual([
      { type: "resize", cols: 100, rows: 30 },
      { type: "resize", cols: 140, rows: 40 },
    ]);
    stop();
  });
});
