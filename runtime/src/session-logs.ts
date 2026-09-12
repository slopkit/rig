/** Per-session ring buffers for ACP (session) and process stdout/stderr. */

import {
  sessionPartFromAcp,
  type SessionPartKind,
  type SessionToolPart,
} from "./session-part.ts";

export type LogStream = "session" | "process";
export type ProcessChannel = "stdout" | "stderr";

/** Who wrote a Process frame. Missing reads as `supervisor`. */
export type LogCategory = "supervisor" | "harness" | "service" | "trigger";

/** Chip order in the Process tab; also the client-side filter set. */
export const LOG_CATEGORIES: readonly LogCategory[] = [
  "supervisor",
  "harness",
  "service",
  "trigger",
];

export const DEFAULT_LOG_CATEGORY: LogCategory = "supervisor";

export type LogFrame = {
  stream: LogStream;
  /** Set for process frames. */
  channel?: ProcessChannel;
  /** Set for process frames; ACP session frames carry none. */
  category?: LogCategory;
  text: string;
  at: string;
  kind?: SessionPartKind;
  tool?: SessionToolPart;
};

export type SessionLogStore = {
  append(
    sessionId: string,
    frame: {
      stream: LogStream;
      channel?: ProcessChannel;
      category?: LogCategory;
      text: string;
      at?: string;
      kind?: SessionPartKind;
      tool?: SessionToolPart;
    },
  ): LogFrame;
  backlog(sessionId: string, stream?: LogStream): LogFrame[];
  subscribe(
    sessionId: string,
    listener: (frame: LogFrame) => void,
  ): () => void;
  clear(sessionId: string): void;
};

type Bucket = {
  frames: LogFrame[];
  bytes: number;
};

const DEFAULT_MAX_BYTES = 1_500_000;

export function createSessionLogStore(
  opts: { maxBytes?: number } = {},
): SessionLogStore {
  const maxBytes = opts.maxBytes ?? DEFAULT_MAX_BYTES;
  const buckets = new Map<string, Bucket>();
  const listeners = new Map<string, Set<(frame: LogFrame) => void>>();

  function bucket(sessionId: string): Bucket {
    let b = buckets.get(sessionId);
    if (!b) {
      b = { frames: [], bytes: 0 };
      buckets.set(sessionId, b);
    }
    return b;
  }

  function trim(b: Bucket): void {
    while (b.bytes > maxBytes && b.frames.length > 0) {
      const dropped = b.frames.shift()!;
      b.bytes -= Buffer.byteLength(dropped.text, "utf8");
    }
  }

  return {
    append(sessionId, frame) {
      // Every process frame names its writer, so readers (the Process pane,
      // the logs WebSocket) never have to guess. ACP frames stay untouched.
      const category =
        frame.category ??
        (frame.stream === "process" ? DEFAULT_LOG_CATEGORY : undefined);
      const item: LogFrame = {
        stream: frame.stream,
        ...(frame.channel ? { channel: frame.channel } : {}),
        ...(category ? { category } : {}),
        text: frame.text,
        at: frame.at ?? new Date().toISOString(),
        ...(frame.kind ? { kind: frame.kind } : {}),
        ...(frame.tool ? { tool: frame.tool } : {}),
      };
      const b = bucket(sessionId);
      b.frames.push(item);
      b.bytes += Buffer.byteLength(item.text, "utf8");
      trim(b);
      const subs = listeners.get(sessionId);
      if (subs) {
        for (const listener of subs) listener(item);
      }
      return item;
    },
    backlog(sessionId, stream) {
      const frames = buckets.get(sessionId)?.frames ?? [];
      return stream ? frames.filter((f) => f.stream === stream) : [...frames];
    },
    subscribe(sessionId, listener) {
      let set = listeners.get(sessionId);
      if (!set) {
        set = new Set();
        listeners.set(sessionId, set);
      }
      set.add(listener);
      return () => {
        set!.delete(listener);
        if (set!.size === 0) listeners.delete(sessionId);
      };
    },
    clear(sessionId) {
      buckets.delete(sessionId);
    },
  };
}

/** Shared store used by services/ACP when no store is injected. */
let sharedStore = createSessionLogStore();

export function getSessionLogStore(): SessionLogStore {
  return sharedStore;
}

export function setSessionLogStore(store: SessionLogStore): void {
  sharedStore = store;
}

/** Format an ACP update for the Session tab. */
export function formatAcpUpdateForLog(update: unknown): string {
  return sessionPartFromAcp(update).text;
}
