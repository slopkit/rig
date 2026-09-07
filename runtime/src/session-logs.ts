/** Per-session ring buffers for ACP (session) and process stdout/stderr. */

export type LogStream = "session" | "process";
export type ProcessChannel = "stdout" | "stderr";

export type LogFrame = {
  stream: LogStream;
  /** Set for process frames. */
  channel?: ProcessChannel;
  text: string;
  at: string;
};

export type SessionLogStore = {
  append(
    sessionId: string,
    frame: {
      stream: LogStream;
      channel?: ProcessChannel;
      text: string;
      at?: string;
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
      const item: LogFrame = {
        stream: frame.stream,
        ...(frame.channel ? { channel: frame.channel } : {}),
        text: frame.text,
        at: frame.at ?? new Date().toISOString(),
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
  if (!update || typeof update !== "object") {
    return String(update ?? "");
  }
  const rec = update as {
    sessionUpdate?: unknown;
    content?: { type?: unknown; text?: unknown };
  };
  const kind = typeof rec.sessionUpdate === "string"
    ? rec.sessionUpdate
    : "update";
  const text =
    rec.content && typeof rec.content.text === "string"
      ? rec.content.text
      : JSON.stringify(update);
  if (kind === "user_message_chunk") return `› ${text}`;
  if (kind === "agent_message_chunk") return text;
  return `[${kind}] ${text}`;
}
