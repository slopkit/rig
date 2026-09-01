export const RUNTIME_CAPABILITIES = ["session-fs"] as const;

export type RuntimeCapability = (typeof RUNTIME_CAPABILITIES)[number];

export function healthz() {
  return {
    ok: true,
    service: "kit-runtime",
    capabilities: [...RUNTIME_CAPABILITIES],
  };
}
