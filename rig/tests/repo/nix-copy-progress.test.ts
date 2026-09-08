import { describe, expect, test } from "bun:test";
import { createNixCopyProgress } from "../../src/lib/nix-copy-progress.ts";

describe("createNixCopyProgress", () => {
  test("sums byte progress from file-transfer activities only", () => {
    const tracker = createNixCopyProgress();
    const lines = [
      '@nix {"action":"start","id":1,"text":"downloading nar","type":101}',
      '@nix {"action":"result","fields":[4096,8192,0,0],"id":1,"type":105}',
      '@nix {"action":"start","id":2,"text":"copying 8 paths","type":103}',
      '@nix {"action":"result","fields":[0,8,2,0],"id":2,"type":105}',
      '@nix {"action":"start","id":3,"text":"downloading other","type":101}',
      '@nix {"action":"result","fields":[1000,2000,0,0],"id":3,"type":105}',
    ];
    let last;
    for (const line of lines) last = tracker.push(line);
    expect(last).toEqual({ doneBytes: 5096, expectedBytes: 10192 });
  });

  test("keeps finished downloads in the total", () => {
    const tracker = createNixCopyProgress();
    tracker.push('@nix {"action":"start","id":1,"type":101}');
    tracker.push('@nix {"action":"result","fields":[800,800,0,0],"id":1,"type":105}');
    tracker.push('@nix {"action":"stop","id":1}');
    tracker.push('@nix {"action":"start","id":2,"type":101}');
    const last = tracker.push('@nix {"action":"result","fields":[100,400,0,0],"id":2,"type":105}');
    expect(last).toEqual({ doneBytes: 900, expectedBytes: 1200 });
  });
});
