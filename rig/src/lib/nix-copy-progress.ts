export type CopyProgress = {
  doneBytes: number;
  expectedBytes: number;
};

const ACT_FILE_TRANSFER = 101;
const RES_PROGRESS = 105;

type NixLogEvent = {
  action?: string;
  id?: number;
  type?: number;
  fields?: number[];
};

export function parseNixLogLine(line: string): NixLogEvent | undefined {
  const body = line.startsWith("@nix ") ? line.slice(5) : line;
  if (!body.startsWith("{")) return undefined;
  try {
    return JSON.parse(body) as NixLogEvent;
  } catch {
    return undefined;
  }
}

export function createNixCopyProgress(): {
  push: (line: string) => CopyProgress | undefined;
  snapshot: () => CopyProgress;
} {
  const live = new Map<number, { done: number; expected: number }>();
  let finishedDone = 0;
  let finishedExpected = 0;

  const snapshot = (): CopyProgress => {
    let done = finishedDone;
    let expected = finishedExpected;
    for (const item of live.values()) {
      done += item.done;
      expected += item.expected;
    }
    return { doneBytes: done, expectedBytes: Math.max(expected, done) };
  };

  return {
    snapshot,
    push(line: string): CopyProgress | undefined {
      const ev = parseNixLogLine(line);
      if (!ev || ev.id == null) return undefined;
      if (ev.action === "start" && ev.type === ACT_FILE_TRANSFER) {
        live.set(ev.id, { done: 0, expected: 0 });
        return snapshot();
      }
      if (ev.action === "result" && ev.type === RES_PROGRESS && live.has(ev.id)) {
        live.set(ev.id, {
          done: ev.fields?.[0] ?? 0,
          expected: ev.fields?.[1] ?? 0,
        });
        return snapshot();
      }
      if (ev.action === "stop" && live.has(ev.id)) {
        const item = live.get(ev.id)!;
        finishedDone += item.done;
        finishedExpected += item.expected;
        live.delete(ev.id);
        return snapshot();
      }
      return undefined;
    },
  };
}
