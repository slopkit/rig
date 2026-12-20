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

/**
 * A Pi model for an `openai-compatible` provider. The layer names ids, display
 * names and optionally the context window; other metadata Pi would read from a
 * catalog is unknown. A window of 0 means unknown: Flue cannot compact on a
 * threshold, and the chat's Context pane reports no usage for the model.
 */
export function modelFromConfig(providerId, id, displayName, baseUrl, contextWindow) {
  return {
    id,
    name: displayName || id,
    api: OPENAI_COMPLETIONS_API,
    provider: providerId,
    baseUrl,
    reasoning: false,
    input: ["text"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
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
    modelFromConfig(providerId, id, model?.name, baseUrl, model?.contextWindow),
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
