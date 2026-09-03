const decoder = new TextDecoder();

/** True when `value` is Elysia's JSON form of a Uint8Array (`{"0":91,...}`). */
function isIndexedByteMap(value: unknown): value is Record<string, number> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const rec = value as Record<string, unknown>;
  if (typeof rec[0] !== "number") return false;
  for (const v of Object.values(rec)) {
    if (typeof v !== "number" || !Number.isInteger(v) || v < 0 || v > 255) {
      return false;
    }
  }
  return true;
}

function decodeByteMap(value: Record<string, number>): string {
  return decoder.decode(Uint8Array.from(Object.values(value)));
}

/** Decode WebSocket / PTY binary payloads as UTF-8 without Node Buffer. */
export function bytesToUtf8(
  data: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): string {
  if (typeof data === "string") {
    if (data.startsWith('{"0":')) {
      try {
        const parsed: unknown = JSON.parse(data);
        if (isIndexedByteMap(parsed)) return decodeByteMap(parsed);
      } catch {
        /* ordinary text that happens to start like JSON */
      }
    }
    return data;
  }
  if (data instanceof ArrayBuffer) return decoder.decode(data);
  if (ArrayBuffer.isView(data)) return decoder.decode(data);
  if (isIndexedByteMap(data)) return decodeByteMap(data);
  if (data && typeof data === "object") return JSON.stringify(data);
  return String(data ?? "");
}
