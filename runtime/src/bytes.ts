const decoder = new TextDecoder();

/** Decode WebSocket / PTY binary payloads as UTF-8 without Node Buffer. */
export function bytesToUtf8(
  data: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): string {
  if (typeof data === "string") return data;
  if (data instanceof ArrayBuffer) return decoder.decode(data);
  if (ArrayBuffer.isView(data)) return decoder.decode(data);
  if (data && typeof data === "object") return JSON.stringify(data);
  return String(data ?? "");
}
