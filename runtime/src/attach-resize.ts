export type AttachResize = {
  cols: number;
  rows: number;
};

/** ASCII RS — not a typed character, so a leaked frame does not print as JSON. */
const RESIZE_KIND = 0x1e;

export function encodeAttachResize(size: AttachResize): Uint8Array {
  const buf = new Uint8Array(5);
  buf[0] = RESIZE_KIND;
  buf[1] = (size.cols >> 8) & 0xff;
  buf[2] = size.cols & 0xff;
  buf[3] = (size.rows >> 8) & 0xff;
  buf[4] = size.rows & 0xff;
  return buf;
}

function validSize(cols: number, rows: number): AttachResize | null {
  if (!Number.isInteger(cols) || !Number.isInteger(rows)) return null;
  if (cols < 1 || rows < 1 || cols > 65535 || rows > 65535) return null;
  return { cols, rows };
}

function asBytes(message: unknown): Uint8Array | null {
  if (message instanceof ArrayBuffer) return new Uint8Array(message);
  if (ArrayBuffer.isView(message)) {
    return new Uint8Array(message.buffer, message.byteOffset, message.byteLength);
  }
  return null;
}

function parseResizeObject(value: unknown): AttachResize | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const rec = value as Record<string, unknown>;
  if (rec.type !== "resize") return null;
  return validSize(Number(rec.cols), Number(rec.rows));
}

function parseResizeJson(text: string): AttachResize | null {
  const trimmed = text.trim();
  if (!trimmed.startsWith("{")) return null;
  try {
    return parseResizeObject(JSON.parse(trimmed) as unknown);
  } catch {
    return null;
  }
}

/** Parse a websocket resize control message. Keystrokes stay raw. */
export function parseAttachResize(message: unknown): AttachResize | null {
  const bytes = asBytes(message);
  if (bytes) {
    if (bytes.byteLength === 5 && bytes[0] === RESIZE_KIND) {
      return validSize((bytes[1]! << 8) | bytes[2]!, (bytes[3]! << 8) | bytes[4]!);
    }
    if (bytes.byteLength > 0 && bytes[0] === 0x7b) {
      return parseResizeJson(new TextDecoder().decode(bytes));
    }
    return null;
  }
  if (typeof message === "string") return parseResizeJson(message);
  return parseResizeObject(message);
}
