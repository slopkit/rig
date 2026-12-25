// Map composed layer model providers into Flue's Pi provider registry.
//
// Layers declare `models.providers.<id>` (`kind = "openai-compatible"`,
// `baseURL`, `apiKeyEnv`, model ids). Materialize writes them into
// `$HOME/harness.json` (`modules/harness/flue.nix`); the service registers each
// with Pi via `setProvider`, so the layer's model ids resolve even when Pi's
// built-in catalog for that provider id names different models.
//
// The build functions are pure and receive Pi's primitives, so they run without
// `@earendil-works/pi-ai` installed.
import { readFileSync } from "node:fs";
import { join } from "node:path";

const OPENAI_COMPLETIONS_API = "openai-completions";

/** Provider configs materialize wrote next to the agent files. */
export function loadProviderConfigs(home = process.env.HOME || "/home/agent") {
  try {
    const parsed = JSON.parse(readFileSync(join(home, "harness.json"), "utf8"));
    const providers = parsed.providers;
    return providers && typeof providers === "object" && !Array.isArray(providers)
      ? providers
      : {};
  } catch {
    return {};
  }
}

const RATE_KEYS = ["input", "output", "cacheRead", "cacheWrite"];

function rate(value, fallback = 0) {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : fallback;
}

function minutes(hhmm) {
  const [h, m] = hhmm.split(":").map(Number);
  return h * 60 + m;
}

/** Whether `at` falls in one of the peak's UTC ranges, on one of its days. */
function inPeak(peak, at) {
  const days = Array.isArray(peak.days) ? peak.days : [1, 2, 3, 4, 5];
  if (!days.includes(at.getUTCDay())) return false;
  const now = at.getUTCHours() * 60 + at.getUTCMinutes();
  return (Array.isArray(peak.hours) ? peak.hours : []).some((range) => {
    const match = /^(\d\d:\d\d)-(\d\d:\d\d)$/.exec(String(range));
    return match ? minutes(match[1]) <= now && now < minutes(match[2]) : false;
  });
}

/**
 * The per-million-token rates in force at `at`, as Pi's `model.cost` takes
 * them. A peak price applies inside the peak's hours; one left unset keeps
 * the base price. No price at all is 0, which records no cost.
 */
export function ratesAt(cost, at = new Date()) {
  const base = Object.fromEntries(RATE_KEYS.map((key) => [key, rate(cost?.[key])]));
  const peak = cost?.peak;
  if (!peak || typeof peak !== "object" || !inPeak(peak, at)) return base;
  return Object.fromEntries(RATE_KEYS.map((key) => [key, rate(peak[key], base[key])]));
}

/**
 * A Pi model for an `openai-compatible` provider. The layer names ids, display
 * names and optionally the context window and price; other metadata Pi would
 * read from a catalog is unknown. A window of 0 means unknown: Flue cannot
 * compact on a threshold, and the chat's Context pane reports no usage for the
 * model.
 *
 * `cost` is a getter, so a provider whose price depends on the hour (DeepSeek's
 * peak) is priced when the call starts: Pi copies the model per request and
 * computes the call's cost from that copy.
 */
export function modelFromConfig(providerId, id, displayName, baseUrl, contextWindow, cost) {
  return {
    id,
    name: displayName || id,
    api: OPENAI_COMPLETIONS_API,
    provider: providerId,
    baseUrl,
    reasoning: false,
    input: ["text"],
    get cost() {
      return ratesAt(cost);
    },
    contextWindow:
      Number.isInteger(contextWindow) && contextWindow > 0 ? contextWindow : 0,
    maxTokens: 0,
  };
}

/** Build a Pi provider from a layer `models.providers.<id>` entry. */
export function providerFromConfig(providerId, config, deps) {
  if (!config || config.kind !== "openai-compatible") return undefined;
  const baseUrl = typeof config.baseURL === "string" ? config.baseURL : "";
  const models = Object.entries(config.models ?? {}).map(([id, model]) =>
    modelFromConfig(providerId, id, model?.name, baseUrl, model?.contextWindow, model?.cost),
  );
  if (models.length === 0) return undefined;
  const envName = typeof config.apiKeyEnv === "string" ? config.apiKeyEnv : undefined;
  const name = config.name || providerId;
  return deps.createProvider({
    id: providerId,
    name,
    ...(baseUrl ? { baseUrl } : {}),
    auth: {
      apiKey: deps.envApiKeyAuth(`${name} API key`, envName ? [envName] : []),
    },
    models,
    api: deps.openAICompletionsApi(),
  });
}

/**
 * Register every composed layer provider with Flue. A later compose entry
 * overrides an earlier provider with the same id, and a registration overrides
 * a built-in of the same id (Pi skips ids already registered).
 */
export function registerProviders(configs, deps) {
  for (const [id, config] of Object.entries(configs)) {
    const provider = providerFromConfig(id, config, deps);
    if (provider) deps.setProvider(provider);
  }
}
