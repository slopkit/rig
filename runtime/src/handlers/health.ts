import { RUNTIME_VERSION } from "../version.ts";

export function healthz() {
  return {
    ok: true,
    service: "kit-runtime",
    version: RUNTIME_VERSION,
  };
}
