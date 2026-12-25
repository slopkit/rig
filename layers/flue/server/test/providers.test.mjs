// Unit tests for the Flue provider registration. Pi primitives are injected, so
// these run against the checkout with plain `node --test`.
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
  loadProviderConfigs,
  modelFromConfig,
  ratesAt,
  providerFromConfig,
  registerProviders,
} from "../src/providers.mjs";

test("reads models.providers from harness.json and tolerates none", () => {
  const home = mkdtempSync(join(tmpdir(), "flue-providers-"));
  writeFileSync(
    join(home, "harness.json"),
    JSON.stringify({ providers: { deepseek: { kind: "openai-compatible" } } }),
  );
  assert.deepEqual(loadProviderConfigs(home), {
    deepseek: { kind: "openai-compatible" },
  });
  writeFileSync(join(home, "harness.json"), JSON.stringify({ mode: "service" }));
  assert.deepEqual(loadProviderConfigs(home), {});
  assert.deepEqual(loadProviderConfigs(join(home, "missing")), {});
});

test("builds a Pi model for an openai-compatible provider", () => {
  const model = modelFromConfig(
    "deepseek",
    "deepseek-chat",
    "DeepSeek Chat",
    "https://api.deepseek.com/v1",
  );
  assert.equal(model.id, "deepseek-chat");
  assert.equal(model.name, "DeepSeek Chat");
  assert.equal(model.api, "openai-completions");
  assert.equal(model.provider, "deepseek");
  assert.equal(model.baseUrl, "https://api.deepseek.com/v1");
});

test("providerFromConfig wires auth, models, and the completions api", () => {
  const deps = {
    createProvider: (input) => ({ ...input, built: true }),
    envApiKeyAuth: (name, envVars) => ({ kind: "apiKey", name, envVars }),
    openAICompletionsApi: () => ({ streams: "openai-completions" }),
  };
  const provider = providerFromConfig(
    "deepseek",
    {
      name: "DeepSeek",
      kind: "openai-compatible",
      baseURL: "https://api.deepseek.com/v1",
      apiKeyEnv: "DEEPSEEK_API_KEY",
      models: { "deepseek-chat": { name: "DeepSeek Chat" } },
    },
    deps,
  );
  assert.equal(provider.id, "deepseek");
  assert.equal(provider.built, true);
  assert.equal(provider.baseUrl, "https://api.deepseek.com/v1");
  assert.deepEqual(provider.auth.apiKey.envVars, ["DEEPSEEK_API_KEY"]);
  assert.equal(provider.models.length, 1);
  assert.equal(provider.models[0].id, "deepseek-chat");
  assert.deepEqual(provider.api, { streams: "openai-completions" });
});

test("registerProviders skips other kinds and empty model lists", () => {
  const registered = [];
  const deps = {
    createProvider: (input) => input,
    envApiKeyAuth: () => ({}),
    openAICompletionsApi: () => ({}),
    setProvider: (provider) => registered.push(provider),
  };
  registerProviders(
    {
      skipped: { kind: "something-else" },
      empty: { kind: "openai-compatible", models: {} },
      deepseek: { kind: "openai-compatible", models: { "deepseek-chat": {} } },
    },
    deps,
  );
  assert.equal(registered.length, 1);
  assert.equal(registered[0].id, "deepseek");
});

test("a declared context window reaches the Pi model; anything else is unknown", () => {
  const model = (window) =>
    modelFromConfig("p", "m", "M", "https://x.test/v1", window).contextWindow;
  assert.equal(model(128000), 128000);
  assert.equal(model(undefined), 0);
  assert.equal(model(null), 0);
  assert.equal(model(0), 0);
  assert.equal(model(-5), 0);
  assert.equal(model("128000"), 0);
});

test("a declared price reaches the Pi model; none records nothing", () => {
  const priced = modelFromConfig("p", "m", "M", "u", 0, { input: 0.15, output: 0.6, cacheRead: 0.003 });
  assert.deepEqual(priced.cost, { input: 0.15, output: 0.6, cacheRead: 0.003, cacheWrite: 0 });
  assert.deepEqual(modelFromConfig("p", "m", "M", "u", 0).cost, { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 });
  // Pi spreads the model per request; the copy keeps the rates of that moment.
  assert.deepEqual({ ...priced }.cost, priced.cost);
});

test("the peak price applies in its UTC hours on its days, and nowhere else", () => {
  const deepseek = {
    input: 0.15, output: 0.6, cacheRead: 0.003, cacheWrite: 0.15,
    peak: { hours: ["01:00-04:00", "06:00-10:00"], days: [1, 2, 3, 4, 5], input: 0.3, output: 1.2, cacheRead: 0.006 },
  };
  const at = (iso) => ratesAt(deepseek, new Date(iso));
  // Friday 2026-12-25.
  assert.deepEqual(at("2026-12-25T06:00:00Z"), { input: 0.3, output: 1.2, cacheRead: 0.006, cacheWrite: 0.15 });
  assert.equal(at("2026-12-25T09:59:00Z").input, 0.3);
  assert.equal(at("2026-12-25T10:00:00Z").input, 0.15);
  assert.equal(at("2026-12-25T04:00:00Z").input, 0.15);
  assert.equal(at("2026-12-25T02:30:00Z").output, 1.2);
  // Saturday: off-peak all day.
  assert.equal(at("2026-12-26T07:00:00Z").input, 0.15);
  assert.equal(ratesAt({ input: -1, output: "x" }).input, 0);
});
