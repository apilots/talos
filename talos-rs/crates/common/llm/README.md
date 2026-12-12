# Model provider integration

Use the [bundled catalog](../../../../conf/talos.yaml) for model IDs, prices
and reasoning options. Managed upgrades preserve operator selections. Verify
availability before choosing a legacy route. Map provider-hosted tools,
artifacts and annotations explicitly.

## HTTP requests

Send requests through [`ModelHttpRequest::send_accepted`](provider/src/http.rs).
Configure `http_timeouts` per provider using the [network defaults](../../infra/config/src/domains/network.rs).
TLS certificate and hostname checks apply to streamed and non-streamed requests.
Setting `tls_insecure_skip_verify: true` for a built-in or custom provider
allows impersonation and interception. Use it only for a trusted endpoint.

The [retry tests](openai/src/request_retry_tests.rs) cover up to five retries
for replayable requests. Transport failures and accepted responses are final.

- HTTP 500, 502, 503, 504 and 529 allow retry without reading the response body.
- HTTP 429 requires a complete error envelope identifying a transient rate
  limit. Quota and billing rejections, including HTTP 402, stop retries.
- The default delay is five seconds. An invalid `Retry-After` or a delay over
  60 seconds stops retries. See the [delay tests](provider/src/http_retry_tests.rs).

## Diagnostics

Explicit provider error fields can reach the requesting client and failure
logs. [TalosError](../../infra/error/src/lib.rs) replaces control characters
and limits details to 2,048 characters. Treat this text as sensitive.
Keep validated upstream request IDs private. The [benchmark runner](../../../../talos-bench/runtime/run_talos.py)
sets `logging.upstream_request_id: false` and strips legacy IDs from collected
provider logs and the evidence summary.

## Wire formats

- The built-in OpenAI provider uses Responses. Omit `llm.openai.protocol` or
  set it to `responses`. Custom providers may select their endpoint's protocol.
- Choose reasoning replay per model. Opt in to `reasoning_content` only for
  Chat endpoints that require it.
- The [Bailian Chat adapter](bailian/src/api.rs) maps [explicit cache fields](https://help.aliyun.com/zh/model-studio/context-cache).
  For a dedicated host, set `llm.bailian.base_url` to the [workspace and region URL](https://help.aliyun.com/zh/model-studio/base-url)
  for the API key.
- Supported [Qwen 3.8 and 4 models](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions)
  with named effort default to `reasoning_effort`. An explicit `thinking_budget`
  selects budget mode. Setting both fails validation.
- Unless parameters select `max_tokens`, the adapter uses `max_completion_tokens`
  for `qwen4-max`, `qwen4-max-preview`, `qwen3.8-max`, `qwen3.8-max-0902`
  and `qwen3.8-flash`.
