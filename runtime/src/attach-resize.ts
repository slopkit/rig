export type AttachResize = {
  cols: number;
  rows: number;
};

export function encodeAttachResize(size: AttachResize): string {
  return JSON.stringify({ type: "resize", cols: size.cols, rows: size.rows });
}

/** Parse a websocket resize control message. Keystrokes and binary stay raw. */
export function parseAttachResize(message: unknown): AttachResize | null {
  let value = message;
  if (typeof message === "string") {
    const trimmed = message.trim();
    if (!trimmed.startsWith("{")) return null;
    try {
      value = JSON.parse(trimmed) as unknown;
    } catch {
      return null;
    }
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const rec = value as Record<string, unknown>;
  if (rec.type !== "resize") return null;
  const cols = Number(rec.cols);
  const rows = Number(rec.rows);
  if (!Number.isInteger(cols) || !Number.isInteger(rows)) return null;
  if (cols < 1 || rows < 1 || cols > 65535 || rows > 65535) return null;
  return { cols, rows };
}
