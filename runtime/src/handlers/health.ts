export function healthz() {
  return { ok: true, service: "kit-runtime" };
}
