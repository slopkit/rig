import { parseLayerRef } from "./registry.ts";
import { isLocalRuntimeUrl } from "./runtime-client.ts";
import {
  ANALYTICS_COMMAND_PATHS,
  ANALYTICS_METRICS,
  type AnalyticsErrorCategory,
  type AnalyticsEvent,
  type AnalyticsProperties,
  type CommandLifecycleInput,
  createAnalyticsEventForBuilder,
  nonNegativeInt,
} from "./analytics-types.ts";

const SAFE_SEGMENT = /^[A-Za-z0-9._-]+$/;

/**
 * Return only the known command path at the beginning of argv.
 * Arguments are intentionally ignored, rather than redacted in place.
 */
export function sanitizeCommand(args: string[]): string {
  const words = args.filter((arg) => typeof arg === "string");
  let match = "";
  for (const path of ANALYTICS_COMMAND_PATHS) {
    const pathWords = path.split(" ");
    if (
      pathWords.length > match.split(" ").filter(Boolean).length &&
      pathWords.every((word, index) => words[index] === word)
    ) {
      match = path;
    }
  }
  return match;
}

function parseSafeNameTag(value: string): { name: string; tag: string } | null {
  const at = value.lastIndexOf("@");
  let name = at > 0 ? value.slice(0, at) : value;
  let tag = at > 0 ? value.slice(at + 1) || "latest" : "latest";
  if (name.includes("/")) name = name.slice(name.lastIndexOf("/") + 1);

  // Published image URLs also use the conventional host/name:tag form.
  const colon = name.lastIndexOf(":");
  if (colon > 0 && at < 0) {
    tag = name.slice(colon + 1);
    name = name.slice(0, colon);
  }
  return SAFE_SEGMENT.test(name) && SAFE_SEGMENT.test(tag) ? { name, tag } : null;
}

export function sanitizeAgentRef(ref: string): { name: string; tag: string } | null {
  if (
    typeof ref !== "string" ||
    ref.length === 0 ||
    /\s/.test(ref) ||
    ref.startsWith("/") ||
    ref.includes("\\")
  ) {
    return null;
  }
  try {
    if (/^(?:https?|s3):\/\//i.test(ref)) {
      const url = new URL(ref);
      const leaf = url.pathname.split("/").filter(Boolean).at(-1);
      return leaf ? parseSafeNameTag(leaf) : null;
    }
    const parsed = parseLayerRef(ref);
    return SAFE_SEGMENT.test(parsed.name) && SAFE_SEGMENT.test(parsed.tag)
      ? { name: parsed.name, tag: parsed.tag }
      : null;
  } catch {
    return parseSafeNameTag(ref);
  }
}

/** Classify a runtime without retaining its host, path, query, or token. */
export function sanitizeRuntimeUrl(url: string | undefined): "local" | "remote" | null {
  if (url === undefined || url.trim() === "") return null;
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return isLocalRuntimeUrl(parsed.toString()) ? "local" : "remote";
  } catch {
    return null;
  }
}

export type SanitizedRuntimeLocation = "local" | "remote" | "hosted" | "unknown";

export function sanitizeRuntimeLocation(value: string | undefined): SanitizedRuntimeLocation {
  return value === "local" || value === "remote" || value === "hosted" ? value : "unknown";
}

export type SanitizedBackend = "nix" | "firecracker" | "unknown";

export function sanitizeBackend(value: string | undefined): SanitizedBackend {
  return value === "nix" || value === "firecracker" ? value : "unknown";
}

export type SanitizedSessionStatus =
  | "creating"
  | "running"
  | "idle"
  | "suspended"
  | "stopped"
  | "failed"
  | "unknown";

export function sanitizeSessionStatus(
  value: string | undefined,
): SanitizedSessionStatus {
  return value === "creating" ||
    value === "running" ||
    value === "idle" ||
    value === "suspended" ||
    value === "stopped" ||
    value === "failed"
    ? value
    : "unknown";
}

const SAFE_VERSION = /^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

export function sanitizeVersion(value: string | undefined): string {
  if (value === "dev" || value === "unknown") return value;
  return value && value.length <= 64 && SAFE_VERSION.test(value) ? value : "unknown";
}

/** Provider or kind id: safe token only, never a URL or free-form payload. */
export function sanitizeTriggerToken(value: string | undefined): string {
  if (!value || value.length > 64 || !SAFE_SEGMENT.test(value)) return "unknown";
  return value;
}

export function errorCategory(error: unknown): AnalyticsErrorCategory {
  if (error == null) return "unknown";
  if (typeof error === "object" && error !== null) {
    const value = error as { name?: unknown; code?: unknown; status?: unknown };
    const name = typeof value.name === "string" ? value.name.toLowerCase() : "";
    const code = typeof value.code === "string" ? value.code.toLowerCase() : "";
    const status = typeof value.status === "number" ? value.status : 0;
    if (name === "aborterror" || name.includes("timeout") || code.includes("timeout")) {
      return "timeout";
    }
    if (status === 401 || status === 403 || name.includes("permission")) {
      return "permission_denied";
    }
    if (status === 404 || name.includes("notfound") || code === "enoent") return "not_found";
    if (name.includes("network") || code.includes("econn") || code.includes("network")) {
      return "network";
    }
    if (name.includes("input") || name.includes("usage") || code === "einval") {
      return "invalid_input";
    }
    if (name.includes("error")) return "internal";
  }
  return "unknown";
}

export function buildCommandCompleted(input: CommandLifecycleInput): AnalyticsEvent {
  const durationMs = nonNegativeInt(input.durationMs, "durationMs");
  const properties: AnalyticsProperties = {
    command: sanitizeCommand(input.args),
    exitCode: input.exitCode,
    durationMs,
    cliVersion: sanitizeVersion(input.cliVersion),
    os: input.os,
    arch: input.arch,
    [ANALYTICS_METRICS.cliCommandCount]: 1,
    [ANALYTICS_METRICS.cliDurationMs]: durationMs,
  };
  return createAnalyticsEventForBuilder(input.anonymousId, "cli.command.completed", {
    ...properties,
  });
}
