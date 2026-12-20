# LLM context windows and max output tokens (December 2026)

Researched 2026-12-20 for rig's global model-metadata table. The table drives the chat UI's context-usage meter and tells the Flue runtime when to compact a conversation.

## Method

- Every number comes from the provider's own docs, fetched on 2026-12-20. OpenRouter numbers come from its public `https://openrouter.ai/api/v1/models` endpoint, fetched the same day: `context_length`, `top_provider.context_length` and `top_provider.max_completion_tokens`.
- No blogs, aggregators or news sites were used.
- Several providers moved their docs. The old URLs now redirect, and the tables cite the new ones:
  - `platform.openai.com/docs/models` → `developers.openai.com/api/docs/models`
  - `ai.google.dev/gemini-api/docs/models` → `aistudio.google.com/docs/models`
  - `docs.x.ai` → `docs.grok.com`
  - `platform.moonshot.ai` → `platform.kimi.ai`
  - `llama.developer.meta.com` → `dev.meta.ai`

## What "context window" means here

The context window is the most tokens one request can hold: input (system prompt, history, tools, images) plus the output the model generates. Max output is the most tokens a single response can contain. For compaction, the usable input budget is roughly `contextWindow − maxOutput you request`.

## Converting shorthand to integers

Some providers write "1M" or "128K" instead of an exact number. "1M" could mean 1000000 or 1048576, and "128K" could mean 128000 or 131072. Those rows are converted to the **smaller, decimal** value (1M → 1000000, 128K → 128000, 256K → 256000, 384K → 384000) and marked "shorthand" in `notes`. An undercount only makes compaction start a little early. An overcount can overflow the window. Rows where the provider prints the exact integer carry no such note.

## Caveats

- **Anthropic.** Every current model has a standard 1M window. No beta header is needed for it any more. A larger output limit, 300K, exists only on the Message Batches API behind the `output-300k-2026-03-24` beta header. Use the synchronous limit (128000) for chat.
- **OpenAI.** The model pages give a single "context window" (1,050,000) and "max output tokens" (128,000). They do not give a separate input cap. Do not assume the whole 1,050,000 can be input.
- **Google Gemini 4.** The pages say the window is "unified input and output". Max output is 65,536 by default and goes up to 1,048,576 only with "long decode". Use 65536.
- **Qwen.** Model Studio states "Max Input" separately, and it is lower than the context window: 991,808 of 1,000,000 for `qwen4-max`. With thinking mode on it is lower still: 983,616.
- **Kimi.** The docs give no model max output. They state only that `max_completion_tokens` "defaults to 131072 and can be set up to 1048576".
- **OpenRouter can differ from the provider's own API.**
  - `context_length` is the largest window any upstream provider offers. `top_provider.context_length` is what the default provider accepts, and it can be smaller. Example: `deepseek/deepseek-chat` lists 163840 but its top provider takes 128000.
  - OpenRouter's `max_completion_tokens` is often 943718, which is exactly 0.9 × 1048576. That looks like an OpenRouter default, not a provider-stated limit. Examples: `z-ai/glm-5.3` (Z.ai states 128K) and `google/gemini-4-carbon` (Google states 65,536 by default).
  - For OpenRouter ids, use the smaller of the two context values.
- **Open-weight models (Llama, gpt-oss, Muse Glimmer).** The model card gives the trained maximum. Hosted endpoints often serve less. Example: Meta's card gives Llama 4 Scout "10M", but OpenRouter's top provider serves 327680. Key these by the host that serves them, not by the card.

---

## Anthropic

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `claude-fable-5-2` | 1000000 | 128000 | Current. Page says "1M tokens" / "128K tokens"; OpenRouter `anthropic/claude-fable-5.2` agrees (1000000 / 128000). Not eligible for the 300K batch output beta. | https://platform.claude.com/docs/en/about-claude/models/overview |
| `claude-opus-5-5` | 1000000 | 128000 | Current. Batch API: 300K output with the `output-300k-2026-03-24` beta. | same |
| `claude-sonnet-5-5` | 1000000 | 128000 | Current. Batch API: 300K output with the beta. | same |
| `claude-haiku-5-5` | 1000000 | 128000 | Current. Batch API: 300K output with the beta. Prompts over 100,000 tokens cost more. | same |
| `claude-opus-5` | 1000000 | 128000 | Previous generation. Batch API: 300K with the beta. | https://platform.claude.com/docs/en/models/opus-5/overview |
| `claude-sonnet-5` | 1000000 | 128000 | Previous generation. Batch API: 300K with the beta. | https://platform.claude.com/docs/en/models/sonnet-5/overview |
| `claude-fable-5-1` | 1000000 | 128000 | Previous generation. | https://platform.claude.com/docs/en/models/fable-5-1/overview |
| `claude-opus-4-8` | 1000000 | 128000 | | https://platform.claude.com/docs/en/models/opus-4-8/overview |
| `claude-opus-4-7` | 1000000 | 128000 | | https://platform.claude.com/docs/en/models/opus-4-7/overview |
| `claude-opus-4-6` | 1000000 | 128000 | | https://platform.claude.com/docs/en/models/opus-4-6/overview |
| `claude-sonnet-4-6` | 1000000 | 128000 | | https://platform.claude.com/docs/en/models/sonnet-4-6/overview |
| `claude-opus-4-5-20251101` (alias `claude-opus-4-5`) | 200000 | 64000 | Deprecated since 2026-11-23; retires 2027-01-22. | https://platform.claude.com/docs/en/models/opus-4-5/overview |
| `claude-haiku-4-5-20251001` (alias `claude-haiku-4-5`) | 200000 | 64000 | "Active (legacy)". | https://platform.claude.com/docs/en/models/haiku-4-5/overview |

"1M" and "128K" are read as 1000000 and 128000. Anthropic's context-windows page gives Haiku 4.5's 200K budget as the integer 200000, and OpenRouter's Anthropic rows give 1000000 / 128000. Mythos 5.x (1M / 128K) has limited availability and is left out. Sonnet 4.5, Opus 4.1, Opus 4 and Sonnet 4 have retired from the Claude API.

## OpenAI

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `gpt-6.3-astra` | 1050000 | 128000 | Current flagship (reasoning). | https://developers.openai.com/api/docs/models/gpt-6.3-astra |
| `gpt-6.2-astra` | 1050000 | 128000 | | https://developers.openai.com/api/docs/models/gpt-6.2-astra |
| `gpt-6-astra` | 1050000 | 128000 | Older Astra, still listed. | https://developers.openai.com/api/docs/models/gpt-6-astra |
| `gpt-6.2-sol` | 1050000 | 128000 | Current Sol (balanced). | https://developers.openai.com/api/docs/models/gpt-6.2-sol |
| `gpt-6-sol` | 1050000 | 128000 | Older Sol. | https://developers.openai.com/api/docs/models/gpt-6-sol |
| `gpt-6.1-terra` | 1050000 | 128000 | Current Terra. `gpt-6-terra` returns 404. | https://developers.openai.com/api/docs/models/gpt-6.1-terra |
| `gpt-6-luna` | 1050000 | 128000 | Current cost-efficient tier. | https://developers.openai.com/api/docs/models/gpt-6-luna |
| `gpt-5.5` | 1050000 | 128000 | Previous generation. | https://developers.openai.com/api/docs/models/gpt-5.5 |
| `gpt-5.4-mini` | 400000 | 128000 | Latest mini tier found; no GPT-6 mini seen. | https://developers.openai.com/api/docs/models/gpt-5.4-mini |
| `gpt-5.4-nano` | 400000 | 128000 | Status: Deprecated. | https://developers.openai.com/api/docs/models/gpt-5.4-nano |
| `gpt-oss-120b` | 131072 | 131072 | Open weights. Hosted windows vary. | https://developers.openai.com/api/docs/models/gpt-oss-120b |
| `gpt-oss-20b` | 131072 | 131072 | Open weights. | https://developers.openai.com/api/docs/models/gpt-oss-20b |

## Google Gemini

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `gemini-4-carbon` | 1048576 | 65536 | Stable; Pro-class. Window is "unified input and output". Output up to 1,048,576 only with long decode. `gemini-4-argon` routes here since 2026-12-15. | https://aistudio.google.com/docs/models/gemini-4-carbon |
| `gemini-4-neon` | 1048576 | 65536 | Stable. Same limits and long-decode note as Carbon. | https://aistudio.google.com/docs/models/gemini-4-neon |
| `gemini-4-hydrogen` | 1048576 | 65536 | Stable. Same limits and long-decode note as Carbon. | https://aistudio.google.com/docs/models/gemini-4-hydrogen |
| `gemini-helium` | 1048576 | 65536 | Stable. 65,536 is the per-request default. | https://aistudio.google.com/docs/models/gemini-helium |
| `gemini-3.8-flash` | 1048576 | 65536 | Stable. `gemini-2.5-pro` routes here. | https://aistudio.google.com/docs/models/gemini-3.8-flash |
| `gemini-3.6-flash` | 1048576 | 65536 | Stable; previous generation. | https://aistudio.google.com/docs/models/gemini-3.6-flash |
| `gemini-3.5-flash-lite` | 1048576 | 65536 | Stable. `gemini-2.5-flash` routes here. | https://aistudio.google.com/docs/models/gemini-3.5-flash-lite |
| `gemini-3.1-flash-lite` | 1048576 | 65536 | Stable. | https://aistudio.google.com/docs/models/gemini-3.1-flash-lite |
| `gemini-3.1-pro-preview` | 1048576 | 65536 | Preview. | https://aistudio.google.com/docs/models/gemini-3.1-pro-preview |
| `gemini-3-flash-preview` | 1048576 | 65536 | Preview. | https://aistudio.google.com/docs/models/gemini-3-flash-preview |

## DeepSeek

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `deepseek-flash` | 1000000 | 384000 | Shorthand: "1M", "MAXIMUM: 384K"; no default output stated. Served by DeepSeek-V4.1-Flash-1214. OpenRouter gives 1048576 / 384000–393216 for the same family. | https://api-docs.deepseek.com/quick_start/pricing |
| `deepseek-v4-pro` | 1000000 | 384000 | Shorthand: "1M", "MAXIMUM: 384K". Served by DeepSeek-V4-Pro-0813. | https://api-docs.deepseek.com/quick_start/pricing |
| `deepseek-v4-flash`, `deepseek-v4-flash-vision-exp` | 1000000 | 384000 | Retired. Requests are served by V4.1-Flash-1214, so the same limits apply. | https://api-docs.deepseek.com/quick_start/pricing |
| `deepseek-chat` | unknown | unknown | Legacy name. The 2026-04-24 changelog says it points to `deepseek-v4-flash` non-thinking mode and "will be discontinued … (2026-07-24)". No later entry says whether it still works. | https://api-docs.deepseek.com/updates |
| `deepseek-reasoner` | unknown | unknown | Legacy name, same entry: points to `deepseek-v4-flash` thinking mode, discontinued 2026-07-24. | https://api-docs.deepseek.com/updates |

If `deepseek-chat` or `deepseek-reasoner` still answer on DeepSeek's API, they route to the V4 Flash family: use 1000000 / 384000 as an unverified guess. Before the V4 switch they had a 128K window. Do not reuse that.

## Mistral

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `mistral-large-4-0` (alias `mistral-large`) | 1000000 | null | Shorthand "1M". v26.10. No max output stated. OpenRouter `mistralai/mistral-large-4-0` gives 1048576 / 262144. | https://docs.mistral.ai/models/mistral-large-4-0 |
| `mistral-small-2603` (also `mistral-small-4-0-26-03`, alias `mistral-small-latest`) | 256000 | null | Shorthand "256K". OpenRouter gives 262144. | https://docs.mistral.ai/models/mistral-small-4-0-26-03 |
| `mistral-5-flash` (also `mistral-5-0-flash`) | 1000000 | 256000 | Public preview. Shorthand: "Max input 1M", "Max output 256K". | https://docs.mistral.ai/models/mistral-5-flash |
| `mistral-5-nano` (also `mistral-5-0-nano`) | 1000000 | 256000 | Public preview. Same shorthand as Flash. | https://docs.mistral.ai/models/mistral-5-nano |
| `mistral-medium-3-5-26-04` (alias `mistral-medium-latest`) | 256000 | null | Shorthand "256K". Deprecated since 2026-10-31. | https://docs.mistral.ai/models/mistral-medium-3-5-26-04 |
| `codestral-2508` (alias `codestral-latest`) | 128000 | null | Shorthand "128K". Deprecated since 2026-11-30; the overview lists retirement on 2026-12-31. OpenRouter lists 256000. | https://docs.mistral.ai/models/codestral-25-08 |
| `devstral-2512` (aliases `devstral-latest`, `devstral-medium-latest`) | 256000 | null | Shorthand "256K". Deprecated 2026-05-22; retirement 2026-07-31 has passed. | https://docs.mistral.ai/models/devstral-2-25-12 |

No current Devstral or Codestral successor appears on the models overview. The Ministral 3 size pages were not read.

## Qwen (Alibaba Cloud Model Studio, international / Singapore)

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `qwen4-max` | 1000000 | 131072 | Max input 991,808 (983,616 with thinking). With thinking: output 262,144 and chain-of-thought 262,144. | https://www.alibabacloud.com/help/en/model-studio/qwen4-max |
| `qwen3.7-plus` | 1000000 | 131072 | Max input 991808 (983616 with thinking); chain-of-thought up to 262144. | https://www.alibabacloud.com/help/en/model-studio/qwen3-7-plus |
| `qwen3.8-flash` | 1000000 | 131072 | Max input 991808 (983616 with thinking). | https://www.alibabacloud.com/help/en/model-studio/qwen3-8-flash |
| `qwen-plus` | 1000000 | 32768 | Same as snapshot `qwen-plus-2025-12-01`. Max input 997952. | https://www.alibabacloud.com/help/en/model-studio/qwen-plus |
| `qwen-flash` | 1000000 | 32768 | Max input 997952. | https://www.alibabacloud.com/help/en/model-studio/qwen-flash |
| `qwen3-coder-flash` | 1000000 | 65536 | Max input 997952. The only Qwen coder model in the index; no `qwen3-coder-plus`. | https://www.alibabacloud.com/help/en/model-studio/qwen3-coder-flash |
| `qwen-max` | 32768 | 8192 | Old: same as snapshot `qwen-max-2025-01-25`. Max input 30720. | https://www.alibabacloud.com/help/en/model-studio/qwen-max |

`qwen3.7-max` and `qwen3.8-max` (legacy) appear only in the feature table, as "1M" context, with output "128k" for 3.8-max. Their own pages were not read.

## Moonshot Kimi

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `kimi-k3.1-pro` | 1048576 | null | The pricing page says "All K3 series models support a 1,048,576-token context window". `max_completion_tokens` defaults to 131072 and can be set up to 1048576. OpenRouter's top provider serves only 770000 / 693000. | https://platform.kimi.ai/docs/pricing/chat |
| `kimi-k3` | 1048576 | null | Same K3-series statement and request limits. | https://platform.kimi.ai/docs/guide/kimi-k3-quickstart.md |
| `kimi-k3.1-pro-highspeed` | 1048576 | null | Covered by the K3-series statement; not stated per model. | https://platform.kimi.ai/docs/pricing/chat |
| `kimi-k2.6`, `kimi-k2.7-code` | 262144 | null | "All K2 series models support a 262,144-token context window". Closed to new users; deprecation expected in late December 2026. | https://platform.kimi.ai/docs/pricing/chat |

## Zhipu / Z.ai GLM

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `glm-5.4` | 1000000 | 128000 | Shorthand "1M" / "128K". OpenRouter gives 1048576 / 943718; that output figure is OpenRouter's default, not Z.ai's. | https://docs.z.ai/guides/llm/glm-5.4.md |
| `glm-5.3` | 1000000 | 128000 | Page says "1M-token context window and a maximum output length of 128K tokens". | https://docs.z.ai/guides/llm/glm-5.3.md |
| `glm-5.3-flash` / `glm-5.3-flashx` / `glm-5.3-flashx-legal` | 1000000 | 128000 | Shorthand "1M" / "128K". One page covers all three ids. | https://docs.z.ai/guides/vlm/glm-5.3-flash.md |
| `glm-5.2` | 1000000 | 128000 | Shorthand "1M" / "128K". | https://docs.z.ai/guides/llm/glm-5.2.md |
| `glm-5` | 200000 | 128000 | Shorthand "200K" / "128K". OpenRouter lists 204800, with its top provider at 198000. | https://docs.z.ai/guides/llm/glm-5 |
| `glm-5.1`, `glm-4.7` | unknown | unknown | Priced on the pricing page, but Z.ai has no model page for either. OpenRouter: `z-ai/glm-5.1` 204800 (top provider 202752) / 65535; `z-ai/glm-4.7` 202752 / 131072. | https://docs.z.ai/guides/overview/pricing |

## xAI Grok

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `grok-4.7` (alias `grok-4.7-latest`) | 500000 | null | Current; xAI says to use it for code too. No `grok-code` model is listed. | https://docs.grok.com/developers/models/grok-4.7 |
| `grok-4.6` | 500000 | null | | https://docs.grok.com/developers/models/grok-4.6 |
| `grok-4.5` (aliases `grok-4.5-latest`, `grok-build-latest`) | 500000 | null | | https://docs.grok.com/developers/models/grok-4.5 |
| `grok-4.3` | 1000000 | null | | https://docs.grok.com/developers/models/grok-4.3 |
| `grok-4.20-0309-reasoning` (alias `grok-4.20`) | 1000000 | null | Non-reasoning and multi-agent variants: 1M in the models table only. OpenRouter `x-ai/grok-4.20` lists 2000000; xAI's own page says 1,000,000. | https://docs.grok.com/developers/models/grok-4.20-0309-reasoning |

xAI's pages state no max output for any Grok model. OpenRouter's values (450000–1800000) are 0.9 × the window, so they are not real limits.

## Meta

| API model id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `muse-wonder-1.0` | 1048576 | null | Preview. | https://dev.meta.ai/docs/models.md |
| `muse-spark-1.3` (also `-1.2`, `-1.1`) | 1048576 | null | | https://dev.meta.ai/docs/models.md |
| Muse Glimmer 1.5 (open weights) | 1048576 | null | Stated in prose: "a 1,048,576-token context window". The exact API id is not in the table; OpenRouter uses `meta/muse-glimmer-1.5`. | https://dev.meta.ai/docs/models.md |
| Muse Ember 1.1, Muse Spark Open | unknown | unknown | No window stated. OpenRouter: 1048576 for both. | https://dev.meta.ai/docs/models.md |
| Llama 4 Scout (`Llama-4-Scout-17B-16E-Instruct`) | 10000000 | null | Shorthand "10M", the trained maximum. Hosts serve far less: OpenRouter's top provider serves 327680 / 16384. | https://dev.meta.ai/llama/docs/model-cards-and-prompt-formats/llama4/ |
| Llama 4 Maverick (`Llama-4-Maverick-17B-128E-Instruct`) | 1000000 | null | Shorthand "1M". OpenRouter serves 524288 / 32768. | https://huggingface.co/meta-llama/Llama-4-Maverick-17B-128E-Instruct |

## OpenRouter (ids rig's openrouter layer declares)

Source for every row: `https://openrouter.ai/api/v1/models`, fetched 2026-12-20.

| OpenRouter id | context window (tokens) | max output (tokens) | notes | source |
|---|---|---|---|---|
| `deepseek/deepseek-chat` | 128000 | 16000 | Exists: "DeepSeek: DeepSeek V3", canonical slug `deepseek/deepseek-chat-v3`. This is the old V3 model, not V4. `context_length` is 163840, but `top_provider.context_length` is 128000, so use 128000. | https://openrouter.ai/deepseek/deepseek-chat |
| `deepseek/deepseek-reasoner` | — | — | **Does not exist on OpenRouter.** It is not in the model list. | https://openrouter.ai/api/v1/models |
| `deepseek/deepseek-v4-flash-latest` | — | — | **Does not exist under that id.** The real id has a tilde: `~deepseek/deepseek-v4-flash-latest`, an alias that "always redirects to the latest model in the DeepSeek V4 Flash family". Today it points to `deepseek/deepseek-v4-flash-0731`. Limits: 1048576 / 384000 (both `context_length` and `top_provider`). The alias still points to 0731, while DeepSeek's own API now serves V4.1-Flash-1214. | https://openrouter.ai/~deepseek/deepseek-v4-flash-latest |
| `stealth/ox-alpha` | — | — | **Does not exist on OpenRouter.** No `stealth/` model is in the list; stealth models are usually withdrawn after their trial. | https://openrouter.ai/api/v1/models |
| `openai/gpt-6-astra` | 1050000 | 128000 | Exists: "OpenAI: GPT-6 Astra", canonical `openai/gpt-6-astra-20260903`. Matches OpenAI's own page. | https://openrouter.ai/openai/gpt-6-astra |

The OpenRouter page URLs follow its normal `openrouter.ai/<id>` pattern. The numbers come from the API endpoint.

---

## Machine-readable summary

`verified: true` means the provider's own page (or OpenRouter's API, for `openrouter/` keys) states the value. Shorthand values are converted with the decimal rule above. `alibaba` is the provider id used for Qwen.

```json
{
  "anthropic/claude-fable-5-2": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/about-claude/models/overview" },
  "anthropic/claude-opus-5-5": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/about-claude/models/overview" },
  "anthropic/claude-sonnet-5-5": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/about-claude/models/overview" },
  "anthropic/claude-haiku-5-5": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/about-claude/models/overview" },
  "anthropic/claude-opus-5": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/opus-5/overview" },
  "anthropic/claude-sonnet-5": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/sonnet-5/overview" },
  "anthropic/claude-fable-5-1": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/fable-5-1/overview" },
  "anthropic/claude-opus-4-8": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/opus-4-8/overview" },
  "anthropic/claude-opus-4-7": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/opus-4-7/overview" },
  "anthropic/claude-opus-4-6": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/opus-4-6/overview" },
  "anthropic/claude-sonnet-4-6": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://platform.claude.com/docs/en/models/sonnet-4-6/overview" },
  "anthropic/claude-opus-4-5": { "contextWindow": 200000, "maxOutput": 64000, "verified": true, "source": "https://platform.claude.com/docs/en/models/opus-4-5/overview" },
  "anthropic/claude-haiku-4-5": { "contextWindow": 200000, "maxOutput": 64000, "verified": true, "source": "https://platform.claude.com/docs/en/models/haiku-4-5/overview" },

  "openai/gpt-6.3-astra": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6.3-astra" },
  "openai/gpt-6.2-astra": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6.2-astra" },
  "openai/gpt-6-astra": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6-astra" },
  "openai/gpt-6.2-sol": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6.2-sol" },
  "openai/gpt-6-sol": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6-sol" },
  "openai/gpt-6.1-terra": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6.1-terra" },
  "openai/gpt-6-luna": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-6-luna" },
  "openai/gpt-5.5": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-5.5" },
  "openai/gpt-5.4-mini": { "contextWindow": 400000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-5.4-mini" },
  "openai/gpt-5.4-nano": { "contextWindow": 400000, "maxOutput": 128000, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-5.4-nano" },
  "openai/gpt-oss-120b": { "contextWindow": 131072, "maxOutput": 131072, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-oss-120b" },
  "openai/gpt-oss-20b": { "contextWindow": 131072, "maxOutput": 131072, "verified": true, "source": "https://developers.openai.com/api/docs/models/gpt-oss-20b" },

  "google/gemini-4-carbon": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-4-carbon" },
  "google/gemini-4-neon": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-4-neon" },
  "google/gemini-4-hydrogen": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-4-hydrogen" },
  "google/gemini-helium": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-helium" },
  "google/gemini-3.8-flash": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-3.8-flash" },
  "google/gemini-3.6-flash": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-3.6-flash" },
  "google/gemini-3.5-flash-lite": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-3.5-flash-lite" },
  "google/gemini-3.1-flash-lite": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-3.1-flash-lite" },
  "google/gemini-3.1-pro-preview": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-3.1-pro-preview" },
  "google/gemini-3-flash-preview": { "contextWindow": 1048576, "maxOutput": 65536, "verified": true, "source": "https://aistudio.google.com/docs/models/gemini-3-flash-preview" },

  "deepseek/deepseek-flash": { "contextWindow": 1000000, "maxOutput": 384000, "verified": true, "source": "https://api-docs.deepseek.com/quick_start/pricing" },
  "deepseek/deepseek-v4-pro": { "contextWindow": 1000000, "maxOutput": 384000, "verified": true, "source": "https://api-docs.deepseek.com/quick_start/pricing" },
  "deepseek/deepseek-v4-flash": { "contextWindow": 1000000, "maxOutput": 384000, "verified": true, "source": "https://api-docs.deepseek.com/quick_start/pricing" },
  "deepseek/deepseek-chat": { "contextWindow": 1000000, "maxOutput": 384000, "verified": false, "source": "https://api-docs.deepseek.com/updates" },
  "deepseek/deepseek-reasoner": { "contextWindow": 1000000, "maxOutput": 384000, "verified": false, "source": "https://api-docs.deepseek.com/updates" },

  "mistral/mistral-large-4-0": { "contextWindow": 1000000, "maxOutput": null, "verified": true, "source": "https://docs.mistral.ai/models/mistral-large-4-0" },
  "mistral/mistral-small-2603": { "contextWindow": 256000, "maxOutput": null, "verified": true, "source": "https://docs.mistral.ai/models/mistral-small-4-0-26-03" },
  "mistral/mistral-5-flash": { "contextWindow": 1000000, "maxOutput": 256000, "verified": true, "source": "https://docs.mistral.ai/models/mistral-5-flash" },
  "mistral/mistral-5-nano": { "contextWindow": 1000000, "maxOutput": 256000, "verified": true, "source": "https://docs.mistral.ai/models/mistral-5-nano" },
  "mistral/mistral-medium-3-5-26-04": { "contextWindow": 256000, "maxOutput": null, "verified": true, "source": "https://docs.mistral.ai/models/mistral-medium-3-5-26-04" },
  "mistral/codestral-2508": { "contextWindow": 128000, "maxOutput": null, "verified": true, "source": "https://docs.mistral.ai/models/codestral-25-08" },
  "mistral/devstral-2512": { "contextWindow": 256000, "maxOutput": null, "verified": true, "source": "https://docs.mistral.ai/models/devstral-2-25-12" },

  "alibaba/qwen4-max": { "contextWindow": 1000000, "maxOutput": 131072, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen4-max" },
  "alibaba/qwen3.7-plus": { "contextWindow": 1000000, "maxOutput": 131072, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen3-7-plus" },
  "alibaba/qwen3.8-flash": { "contextWindow": 1000000, "maxOutput": 131072, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen3-8-flash" },
  "alibaba/qwen-plus": { "contextWindow": 1000000, "maxOutput": 32768, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen-plus" },
  "alibaba/qwen-flash": { "contextWindow": 1000000, "maxOutput": 32768, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen-flash" },
  "alibaba/qwen3-coder-flash": { "contextWindow": 1000000, "maxOutput": 65536, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen3-coder-flash" },
  "alibaba/qwen-max": { "contextWindow": 32768, "maxOutput": 8192, "verified": true, "source": "https://www.alibabacloud.com/help/en/model-studio/qwen-max" },

  "moonshot/kimi-k3.1-pro": { "contextWindow": 1048576, "maxOutput": null, "verified": true, "source": "https://platform.kimi.ai/docs/pricing/chat" },
  "moonshot/kimi-k3": { "contextWindow": 1048576, "maxOutput": null, "verified": true, "source": "https://platform.kimi.ai/docs/pricing/chat" },
  "moonshot/kimi-k3.1-pro-highspeed": { "contextWindow": 1048576, "maxOutput": null, "verified": true, "source": "https://platform.kimi.ai/docs/pricing/chat" },
  "moonshot/kimi-k2.6": { "contextWindow": 262144, "maxOutput": null, "verified": true, "source": "https://platform.kimi.ai/docs/pricing/chat" },
  "moonshot/kimi-k2.7-code": { "contextWindow": 262144, "maxOutput": null, "verified": true, "source": "https://platform.kimi.ai/docs/pricing/chat" },

  "zai/glm-5.4": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://docs.z.ai/guides/llm/glm-5.4.md" },
  "zai/glm-5.3": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://docs.z.ai/guides/llm/glm-5.3.md" },
  "zai/glm-5.3-flash": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://docs.z.ai/guides/vlm/glm-5.3-flash.md" },
  "zai/glm-5.3-flashx": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://docs.z.ai/guides/vlm/glm-5.3-flash.md" },
  "zai/glm-5.2": { "contextWindow": 1000000, "maxOutput": 128000, "verified": true, "source": "https://docs.z.ai/guides/llm/glm-5.2.md" },
  "zai/glm-5": { "contextWindow": 200000, "maxOutput": 128000, "verified": true, "source": "https://docs.z.ai/guides/llm/glm-5" },
  "zai/glm-5.1": { "contextWindow": 202752, "maxOutput": 65535, "verified": false, "source": "https://openrouter.ai/api/v1/models" },
  "zai/glm-4.7": { "contextWindow": 202752, "maxOutput": 131072, "verified": false, "source": "https://openrouter.ai/api/v1/models" },

  "xai/grok-4.7": { "contextWindow": 500000, "maxOutput": null, "verified": true, "source": "https://docs.grok.com/developers/models/grok-4.7" },
  "xai/grok-4.6": { "contextWindow": 500000, "maxOutput": null, "verified": true, "source": "https://docs.grok.com/developers/models/grok-4.6" },
  "xai/grok-4.5": { "contextWindow": 500000, "maxOutput": null, "verified": true, "source": "https://docs.grok.com/developers/models/grok-4.5" },
  "xai/grok-4.3": { "contextWindow": 1000000, "maxOutput": null, "verified": true, "source": "https://docs.grok.com/developers/models/grok-4.3" },
  "xai/grok-4.20-0309-reasoning": { "contextWindow": 1000000, "maxOutput": null, "verified": true, "source": "https://docs.grok.com/developers/models/grok-4.20-0309-reasoning" },

  "meta/muse-wonder-1.0": { "contextWindow": 1048576, "maxOutput": null, "verified": true, "source": "https://dev.meta.ai/docs/models.md" },
  "meta/muse-spark-1.3": { "contextWindow": 1048576, "maxOutput": null, "verified": true, "source": "https://dev.meta.ai/docs/models.md" },
  "meta/muse-glimmer-1.5": { "contextWindow": 1048576, "maxOutput": null, "verified": true, "source": "https://dev.meta.ai/docs/models.md" },
  "meta/llama-4-scout": { "contextWindow": 10000000, "maxOutput": null, "verified": true, "source": "https://dev.meta.ai/llama/docs/model-cards-and-prompt-formats/llama4/" },
  "meta/llama-4-maverick": { "contextWindow": 1000000, "maxOutput": null, "verified": true, "source": "https://huggingface.co/meta-llama/Llama-4-Maverick-17B-128E-Instruct" },

  "openrouter/deepseek/deepseek-chat": { "contextWindow": 128000, "maxOutput": 16000, "verified": true, "source": "https://openrouter.ai/api/v1/models" },
  "openrouter/~deepseek/deepseek-v4-flash-latest": { "contextWindow": 1048576, "maxOutput": 384000, "verified": true, "source": "https://openrouter.ai/api/v1/models" },
  "openrouter/openai/gpt-6-astra": { "contextWindow": 1050000, "maxOutput": 128000, "verified": true, "source": "https://openrouter.ai/api/v1/models" }
}
```

`openrouter/deepseek/deepseek-reasoner`, `openrouter/deepseek/deepseek-v4-flash-latest` (without the tilde) and `openrouter/stealth/ox-alpha` are left out because those ids do not exist on OpenRouter.

## Open questions

1. **Shorthand values.** DeepSeek ("1M", "384K"), Mistral ("1M", "256K", "128K"), Z.ai ("1M", "200K", "128K") and Meta's Llama 4 card ("10M", "1M") never print exact integers. This file uses the lower decimal reading. OpenRouter reports the binary readings for DeepSeek and Mistral (1048576, 262144, 393216), so the true values may be slightly higher.
2. **`deepseek-chat` / `deepseek-reasoner`.** DeepSeek planned to retire them on 2026-07-24, and no later changelog entry says whether they still work. Before relying on either name, call `GET https://api.deepseek.com/models` with a key.
3. **rig's OpenRouter ids.** `deepseek/deepseek-reasoner` and `stealth/ox-alpha` do not exist, and `deepseek/deepseek-v4-flash-latest` needs a leading `~`. `deepseek/deepseek-chat` exists but is the old V3 model with a 128000 window from its top provider, not V4.
4. **Max output unknown.** xAI (every Grok model), Kimi K3.x (only a request cap of up to 1048576), Mistral Large 4 / Small 4, and Meta's models. These are left `null`. Do not fill them from OpenRouter's 0.9 × window values.
5. **OpenAI.** No input cap is stated separately from the 1,050,000 window. The overview's "View more" list was not expanded, so a GPT-6-generation mini, nano or pro model may exist. `gpt-6.1-sol` was not checked.
6. **Z.ai `glm-5.1` and `glm-4.7`.** Neither has a Z.ai model page. The values in the JSON come from OpenRouter and are marked unverified.
7. **Qwen.** `qwen3-max`, `qwen3.7-max` and `qwen3-coder-plus` have no model pages; `qwen3.8-max` is listed only as legacy. Only `qwen3-coder-flash` is documented as a coder model.
8. **Mistral coding models.** Codestral retires 2026-12-31 and Devstral 2's retirement date has passed. No successor is documented, so a rig default pointing at either needs changing.
