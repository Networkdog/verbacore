# Foundry Inference API Compatibility

Research date: 2026-10-04. This document distinguishes published API contracts,
implemented client behavior, and behavior that still needs a deployed-model test.
Model catalogs and vendor documentation change independently of this application.

## Recommendation

Treat **hosting provider**, **wire protocol**, and **model request options** as
separate decisions. A deployment named `production` conveys no reliable model
capabilities. Extending a `gpt-5`/`gpt-6` prefix list cannot solve this problem.

Use the smallest supported text request by default. Add optional parameters only
when the selected deployment's model/version documents them. Do not copy every
parameter from a quickstart, and do not assume an SDK validates model capabilities.

## Research Findings

| Model/API family | Foundry resource route | Request and response differences |
| --- | --- | --- |
| OpenAI-compatible Chat Completions, including applicable DeepSeek and Kimi deployments | `/openai/v1/chat/completions` | `model` is a deployment name. Uses `messages` and `choices[0].message.content`; streaming uses `choices[0].delta.content`. v1 GA does not require a dated `api-version`. Parameter support still depends on the model. [1][2][3] |
| Anthropic Claude Messages | `/anthropic/v1/messages` | Uses `x-api-key` and `anthropic-version: 2023-06-01` for API-key authentication. `system` is top-level and `max_tokens` is required. Non-streaming text is in `content[]` blocks, not `choices`. [4][5] |
| Claude thinking | Messages route | Budgeted thinking uses `thinking.type=enabled` plus `budget_tokens >= 1024` and below `max_tokens`. Adaptive thinking uses `thinking.type=adaptive`; explicit effort belongs under `output_config.effort`. Supported thinking modes and effort values vary by Claude version. Newer models can reject sampling overrides altogether. [5][6] |
| Kimi | Chat Completions route for cataloged Foundry chat models | The Azure catalog identifies the chat-completion capability, but does not establish one shared optional-parameter schema for all versions. Moonshot's current upstream reference demonstrates fixed sampling and different reasoning controls across versions. For example, K2.6 uses `thinking` and fixed temperature depending on mode; K2.7 Code has stricter thinking controls; K3 uses `reasoning_effort`. Upstream availability or parameter support is not proof of Azure deployment support. [2][7] |
| DeepSeek | Chat Completions route | Microsoft's reasoning guidance warns against assuming support for `temperature`, `top_p`, and penalties. Final `content` is distinct from `reasoning_content`. The tutorial uses `max_tokens`, while general reasoning guidance also discusses `max_completion_tokens`; verify the actual model/API before overriding either. [3][8] |

**Foundry is not one uniform hosting or API contract.** The catalog distinguishes
models sold by Azure from partner offers. Claude also has different hosting offers.
Do not infer residency, licensing, authentication, or optional parameters solely
from a catalog label. This change adds protocol support, not a hosting guarantee.

### Why defaults are safer

- `temperature` omission lets the model use its own default. Setting it to `1`
  everywhere is not equivalent: some models reject the parameter itself.
- `reasoning_effort` is not a universal reasoning switch. Claude has another
  schema, and a Kimi or DeepSeek version may reject or constrain the field.
- `developer` is not a universal instruction role. It must not be selected merely
  because reasoning is enabled. Some integrations prefer instructions in `user`.
- Token-limit field names and budgets differ. Claude requires `max_tokens`, and
  reasoning tokens can consume the output budget before any final text appears.
- A successful HTTP status does not mean a complete answer: SSE error events,
  token-limit stops, tool requests, and broken streams require separate handling.

## Implemented Settings

Choose **Microsoft Foundry**, enter the **resource** endpoint, resource API key,
and the exact **deployment name**, then select an API protocol:

| Deployment | API protocol | Endpoint example |
| --- | --- | --- |
| Chat-compatible GPT, DeepSeek, Kimi, or other documented chat models | OpenAI Chat Completions | `https://<resource>.services.ai.azure.com` |
| Claude through Foundry | Anthropic Messages | `https://<resource>.services.ai.azure.com` |

The client builds the appropriate operation path. Matching base URLs or full
operation URLs are also accepted without appending the operation twice. Existing
**Azure OpenAI** retains its deployment-scoped, dated API route. **Custom** can
select either protocol, including an explicitly configured proxy.

### Default behavior

- No model-name parameter heuristics and no explicit `temperature`, `top_p`, or
  penalty fields.
- Chat Completions sends no output-limit or reasoning override by default.
- Messages sends its required `max_tokens`, defaulting to 8192. This is a client
  output ceiling, not an assertion about the model's maximum.
- Instructions default to `system` for Chat Completions and top-level `system`
  for Messages. `developer` and a merged single `user` message are explicit choices
  for Chat Completions.
- Changing provider, protocol, or deployment resets model-specific overrides.
  Loading settings preserves arbitrary deployment names outside the suggestion list.

### Advanced request options

| Setting | Wire behavior |
| --- | --- |
| Model defaults | Omit optional reasoning fields; this does **not** guarantee reasoning is disabled. |
| `reasoning_effort` | Chat Completions only. Sends the explicitly selected value; `default` omits it. Accepted values are a protocol-level choice list, not a promise that every model accepts every value. |
| `thinking: enabled` / `thinking: disabled` | Explicit Chat Completions extensions for deployments that document this schema. Disabled thinking is also available for Messages models that support it. No automatic vendor-based selection. |
| Claude adaptive thinking | Messages `thinking.type=adaptive`, with optional `output_config.effort`. |
| Claude budgeted thinking | Messages `thinking.type=enabled` and `budget_tokens`. Invalid budgets are rejected locally. |
| Output token parameter | Chat Completions: omit, `max_tokens`, or `max_completion_tokens`. Messages always uses `max_tokens`. |

The client rejects protocol-incompatible combinations before sending HTTP. It
cannot certify optional parameter support for a particular remote deployment.
For example, a model requiring `thinking.keep=all` should use model defaults here;
the UI does not expose every vendor-specific extension.

Legacy `ReasoningEffort="none"` meant omission and keeps that meaning when no new
reasoning-mode setting exists. An explicit new `reasoning_effort` mode with `none`
actually sends `none`. Existing non-empty legacy efforts are preserved for
Chat Completions; their instruction role is no longer automatically changed.

## Error and State Handling

- HTTP 400 reports request/model-option errors; 401, 403, and 404 retain distinct
  authentication, authorization, and endpoint/deployment guidance. Server error
  message, type, code, and parameter are retained when available.
- There is no blind retry that removes options or changes protocols. A failed
  stream is not replayed after partial text has been displayed.
- SSE frames support multiple `data:` lines and both protocol termination forms.
  Unknown events are skipped, but error events and malformed data fail explicitly.
- Claude thinking/tool blocks and Chat Completions `reasoning_content` are not
  rendered as final dictionary or translation content.
- Empty final text, token-limit stops, unsupported tool/continuation stops, and
  premature stream termination fail before the lookup is saved as successful.
- Cache identity includes endpoint, protocol, deployment, instruction role,
  reasoning configuration, token settings, languages, mode, and normalized input.
  It contains no API key. Older cache identities are not reused for these requests.
- Settings use the existing source-generated JSON and DPAPI flow. Invalid options
  do not mutate the active settings or write the settings file.

## Scope and Next Step

This implementation covers both API-key-authenticated and **Microsoft Entra ID Service Principal**
(`OAuth 2.0 client_credentials`) resource endpoints across **Azure OpenAI** (`scope = https://cognitiveservices.azure.com/.default`,
`Cognitive Services OpenAI User` role) and **Microsoft Foundry** (`scope = https://ai.azure.com/.default`,
`Foundry User` or `Cognitive Services User` role, supporting both `/openai/v1/chat/completions` and `/anthropic/v1/messages`
with `Authorization: Bearer <token>`), including resources with `disableLocalAuth: true` and Entra-only
deployments. Client secrets are encrypted at rest via Windows DPAPI (`azureClientSecretProtected`),
Settings includes a one-click **Test Auth** verification action, and acquired Bearer tokens are cached
in memory with both monotonic and wall-clock UTC expiry checks until 5 minutes before expiry (safe across
Windows sleep/hibernation, and evicted immediately on credential rotation or HTTP 401). A VerbaCore-owned
interactive browser sign-in, project-endpoint SDK agents, Responses API, tool execution, and multimodal requests remain out of scope.

**Microsoft Entra ID Azure CLI sign-in** (`azure_auth_mode = EntraAzureCli`) sends the same
`Authorization: Bearer <token>` requests to the same endpoints and audiences, but VerbaCore stores no
client ID or secret. It runs `az account get-access-token --resource <audience> --output json`
(plus `--tenant <id>` only when the optional Tenant ID is set) as a hidden child process, where
`<audience>` is `https://cognitiveservices.azure.com` for Azure OpenAI and `https://ai.azure.com`
for Foundry. User sign-in is delegated to `az login`; VerbaCore does not open a browser itself.

- The process is bounded by a 30 second deadline and by the lookup `CancelToken`. On either, the
  whole process tree is terminated (`taskkill /T`), so no orphaned `az`/`python` child keeps running.
- Only a conservative argument character set (letters, digits, `-`, `.`, `_`, and `:` `/` for the
  resource URL) reaches the command line, because `az` is a `.cmd` script run through `cmd.exe`.
  Anything else, including the `common`/`organizations`/`consumers` pseudo tenants, is rejected
  before a process starts.
- Token text is never placed in an error message or `Debug` output. Failures map to actionable
  guidance: Azure CLI missing, sign-in required (`az login`), timeout, cancellation, or unparseable output.
- Tokens are cached in memory under a key built from the audience and tenant (a separate domain tag
  keeps these keys disjoint from Service Principal keys). The cache follows the same safety margin as
  the Service Principal flow, is cleared by **Test Auth** and by HTTP 401, and never reaches disk.
- Token acquisition is single-flight and warmed up. When the popup is shown and no usable token is
  cached, a background `VerbaCore.TokenWarm` thread requests one, so the first lookup normally finds
  it cached. A lookup that starts during the warm-up waits for it (still honoring its `CancelToken`)
  and reuses the result instead of starting a second `az`. A failed warm-up is silent and is not
  repeated for 30 seconds; the lookup that follows tries on its own and reports the actionable error.
  Nothing is warmed at startup or when settings are saved, and API key mode never warms up.
- Authorization stays in Azure RBAC. The signed-in user, or a group the user belongs to, needs
  `Cognitive Services OpenAI User` (or an equivalent data-plane role) on the resource. Every device
  that uses this mode needs its own `az login` by a member of that group.
- As with the Service Principal mode, the token is sent to the configured HTTPS endpoint. The
  host is not restricted to Azure domains, so only configure endpoints you trust.

Local HTTP fixtures prove request/response contracts, not regional availability,
authorization, quota, or live model compatibility.

A live smoke test of the Azure CLI sign-in mode used a Microsoft Entra user holding
`Cognitive Services OpenAI User` on a Microsoft Foundry resource in Korea Central with a
`gpt-5.4-mini` GlobalStandard deployment. The Azure OpenAI deployment path
(`api-version=2024-10-21`, audience `https://cognitiveservices.azure.com`) and the Foundry
`/openai/v1/chat/completions` path (audiences `https://ai.azure.com` and
`https://cognitiveservices.azure.com`, hosts `*.cognitiveservices.azure.com` and
`*.services.ai.azure.com`) all returned HTTP 200, and `verbacore-bench --verify-live-entra`
completed streamed and non-streamed lookups in both provider modes. `az` takes about 1.3 to
1.6 seconds to return a token; the warm-up above starts it when the popup opens, so a first lookup
normally does not wait for it, and later lookups reuse the cached token. Not verified
live: the Anthropic Messages path, the cache behavior across a full token lifetime, and
organization policies that could block a particular deployment.

For further automation, add an opt-in deployment profile keyed by the **actual
publisher/model/version and API operation**, with a versioned capability record
and a user-triggered minimal connection test. Use deployment metadata as identity,
not a guessed prefix. Unknown versions should retain conservative defaults, not
inherit every capability of an older model. Official SDKs can simplify richer
protocol support, but do not replace this capability policy.

## Latency

A lookup pays for a token (first lookup only), the server time to the first byte, and the decoding of the answer.
The prompt size drives the second cost and the output length drives the third, so the Dictionary and Assist prompts
are short and have a fixed layout. The Translate prompt is unchanged.

Measured in December 2026 against a Microsoft Foundry resource in Korea Central with a `gpt-5.4-mini` GlobalStandard
deployment, reasoning effort `none` or omitted. The calls were direct streamed `/openai/v1/chat/completions` requests
with an Azure CLI token (not the app), repeated over several sessions. Values are medians in milliseconds, with the
range of the per-session medians in parentheses. "First byte" is the time to the response headers, "first token" the
time to the first content delta, and "total" the time to the end of the stream.

| Mode | Prompt | Runs | First byte | First token | Total | Output tokens | Prompt tokens |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Dictionary | previous | 46 | 1260 (954-1326) | 1263 | 3521 (3216-3759) | 488 | 1011 |
| Dictionary | current | 40 | 205 (201-209) | 206 | 1168 (1102-1181) | 206 | 284 |
| Assist | previous | 16 | 693 (679-1252) | 695 | 3237 (3102-3906) | 596 | 359 |
| Assist | current | 16 | 332 (318-340) | 341 | 1169 (1104-1177) | 172 | 170 |
| Translate | unchanged | 21 | 472 (444-480) | 520 | 794 (794-943) | 95 | 443 |

- About 1,000 prompt tokens cost about 1 second before the first byte; about 280 cost about 0.2 seconds. Wording
  mattered too: trial prompts with imperative phrases such as "required" or "always keep" had a first byte of 450 to
  700 ms at a similar size. The server-side cause is not verified.
- Cutting the Dictionary output from about 490 to about 205 tokens removes most of the decode time.
- Other models do not win in total time. With effort omitted, the `luna` and `terra` generations spend reasoning
  tokens (first token 1.7 to 2.8 seconds). With effort `none` they reach the first token in 0.57 to 0.82 seconds, but
  the automatic reasoning mode does not send `none`, and even then a short Dictionary lookup took 2.0 to 2.2 seconds
  in total against 1.1 to 1.2 seconds for `gpt-5.4-mini`. `gpt-6.2-sol` rejects `none` (HTTP 400), `gpt-chat-latest`
  accepts only `medium`, and `gpt-5.4-nano` writes longer answers with more format drift.
- An asynchronous content filter policy attached to a copy of the deployment did not change the latency. The default
  content filter stays in place.
- Compressing the Translate prompt showed no measurable gain (total 714 to 978 ms against 794 to 943 ms). Dropping the
  verbatim source paragraphs from the translation would bring the total to about 340 ms (9 runs), but it changes the
  paragraph-by-paragraph layout shown in the popup, so the output contract is unchanged.

The shorter Dictionary output is less detailed. It has one or two sentences where the previous prompt produced three
paragraphs, two examples instead of three, no nuance tag on the examples, and no synonym or antonym list. Format
adherence is not perfect: in trials, French `dépaysement` left its IPA outside backticks in 2 of 3 runs, and 1 of 6
native-language inputs (`눈치`) omitted the foreign-word title; both stayed readable. A stray Cyrillic or Arabic letter
inside the Korean phonetic spelling appeared in 5 of 510 outputs from other trial prompts, in none of the 40 outputs of
the adopted prompt, and in none of 83 outputs of the previous prompt at effort `none` or omitted. These samples are too
small to say whether the prompt changes that rate.

The cache identity does not contain the prompt text, so an entry created with the previous, longer prompt is served
until `cache_ttl_days` (default 7) expires. The benchmark scripts are not part of the repository.

## Validation

```powershell
cargo test --release
```

`tests/parity_and_contracts.rs` uses deterministic mock HTTP transports, a fake Azure CLI token source, a fake `az.cmd` (argument validation, bounded output capture, timeout, cancellation, and process-tree termination), `serde` settings snapshots, and offscreen Direct2D renders across four languages (`ko`, `en`, `ja`, `zh`) and two widths (`480`, `760`), checking label overflow, option state resets, custom model preservation, and invalid-save rejection without writing user settings or calling an AI service or the real Azure CLI. `entra_token_prewarm_contract` drives the token warm-up with a delayed fake `az` (one `az` run for a lookup that arrives mid-warm-up, no repeat when cached, silent failure with back-off, no warm-up for API key mode, cancellation while waiting), and `lookup_prompts_stay_lean_and_keep_the_output_contract` pins the output layout and length ceilings of the Dictionary and Assist prompts. The tests do not assert latency. This does not replace a live deployment smoke test.

## Sources

1. [Microsoft: OpenAI v1 API and non-OpenAI model support](https://learn.microsoft.com/en-us/azure/foundry/openai/api-version-lifecycle)
2. [Microsoft: Foundry Models sold by Azure](https://learn.microsoft.com/en-us/azure/foundry/foundry-models/concepts/models-sold-directly-by-azure)
3. [Microsoft: Use reasoning models](https://learn.microsoft.com/en-us/azure/foundry/foundry-models/how-to/use-chat-reasoning)
4. [Microsoft: Deploy and use Claude in Foundry](https://learn.microsoft.com/en-us/azure/foundry/foundry-models/how-to/use-foundry-models-claude)
5. [Anthropic: Create a Message](https://platform.claude.com/docs/en/api/messages/create)
6. [Anthropic: Streaming messages](https://platform.claude.com/docs/en/build-with-claude/streaming)
7. [Moonshot: Model parameter reference](https://platform.kimi.ai/docs/api/models-overview)
8. [Microsoft: DeepSeek reasoning tutorial](https://learn.microsoft.com/en-us/azure/foundry/foundry-models/tutorials/get-started-deepseek-r1)
9. [Microsoft: Partner model catalog and Claude hosting notes](https://learn.microsoft.com/en-us/azure/foundry/foundry-models/concepts/models-from-partners)