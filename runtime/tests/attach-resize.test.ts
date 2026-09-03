import { describe, expect, test } from "bun:test";
import { encodeAttachResize, parseAttachResize } from "../src/attach-resize.ts";

describe("parseAttachResize", () => {
  test("reads a JSON resize control message", () => {
    expect(parseAttachResize('{"type":"resize","cols":120,"rows":40}')).toEqual({
      cols: 120,
      rows: 40,
    });
  });

  test("reads JSON delivered as websocket binary", () => {
    const bytes = new TextEncoder().encode('{"type":"resize","cols":120,"rows":40}');
    expect(parseAttachResize(bytes)).toEqual({ cols: 120, rows: 40 });
  });

  test("reads the binary resize frame", () => {
    expect(parseAttachResize(encodeAttachResize({ cols: 132, rows: 43 }))).toEqual({
      cols: 132,
      rows: 43,
    });
  });

  test("reads an already-parsed resize object", () => {
    expect(parseAttachResize({ type: "resize", cols: 100, rows: 30 })).toEqual({
      cols: 100,
      rows: 30,
    });
  });

  test("rejects keystrokes and invalid sizes", () => {
    expect(parseAttachResize("hello")).toBeNull();
    expect(parseAttachResize(new TextEncoder().encode("x"))).toBeNull();
    expect(parseAttachResize({ type: "resize", cols: 0, rows: 24 })).toBeNull();
    expect(parseAttachResize({ type: "resize", cols: 80, rows: -1 })).toBeNull();
  });
});
