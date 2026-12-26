# `talos-llm-mock` (`mockllm`)

Private workspace crate (`publish = false`) providing one loopback HTTP mock
server for Chat Completions (`/chat/completions`), Responses (`/responses`), and
Messages (`/messages`), plus the thin `mockllm` executable.

## Rust API

Add `talos-llm-mock.workspace = true` to `[dev-dependencies]`:

- `MockHttpServer::start(replies)` — fixed sequence of `MockResponse` values.
- `MockHttpServer::start_with_handler(|path, body| ...)` — dynamic synchronous
  `POST` handler reusing the same HTTP transport.
- `MockHttpServer::start_script(script)` — ordered `MockScript` validation with
  `wait_for_request` and `shutdown()` verification.

## CLI (`mockllm`)

### Dynamic stdio mode

```bash
mockllm --stdio [PORT] [--bind <ip>]
```

1. Binds `127.0.0.1:PORT` by default (`PORT` defaults to ephemeral `0`).
   `--bind <ip>` is an explicit IP-only opt-in (no DNS resolution), e.g.
   `mockllm --stdio --bind 0.0.0.0` for Docker container acceptance.
2. Prints the bound URL (`http://<ip>:<port>`) as the first stdout line and
   flushes.
3. For each HTTP `POST`, writes one JSON line to stdout and flushes:
   `{"path":"/any-prefix/v1/messages","headers":{...lowercase...},"body":{...}}`
   then reads one JSON reply line from stdin. Only this exchange is serialized;
   response delivery runs concurrently so slow/held streams never block others.
4. Shuts down cleanly on stdin EOF or `SIGINT`/`SIGTERM`.

### Static script mode

```bash
mockllm [--script] <script.json>
```

Prints the server URL on stdout, serves ordered `steps` matching
`/chat/completions`, `/responses`, or `/messages`, and verifies all required
steps on stdin EOF or `SIGINT`/`SIGTERM` (exit `0` on pass, `1` on failure).
`GET <url>/__mock/observed` returns the observed request count without consuming
a step.

Example static script (`script.json`):

```json
{
  "steps": [
    {
      "expect": { "model": "gpt-test", "user_contains": "run echo" },
      "response": {
        "tool": { "id": "call_1", "name": "Bash", "arguments": { "command": "echo hi" } }
      }
    },
    {
      "expect": { "model": "gpt-test", "tool_call_id": "call_1", "tool_result_contains": "hi" },
      "response": { "text": "completed: hi" }
    }
  ]
}
```

## Shared reply format

Used by both `--stdio` reply lines and `steps[].response` (unknown fields are
rejected):

- `{"text": "..."}` — protocol-correct JSON or SSE (per `body.stream`) with
  positive token usage.
- `{"tool": {"id": "call1", "name": "Bash", "arguments": {...}}}` — protocol-correct
  tool call JSON or SSE with positive token usage.
- `{"status": 502, "json": {...}, "headers": {"x-request-id": "fixture-http-502"}}`
  — explicit numeric status (`100..=599`) + JSON (`429` auto-adds
  `retry-after: 0`).
- `{"sse": [event, ...]}` — explicit SSE events (Chat: `data:` + `[DONE]`;
  Responses/Messages: `event: <type>` + `data:`).
- `{"chunks": [{"delay_ms": 10, "data": "raw"}], "content_type": "..."}` — exact
  wire chunks.

Optional modifiers on all reply shapes: `headers`, `delay_ms`,
`wait_for_disconnect`, `truncate`. HTTP requests must include `Content-Length`
(chunked request bodies are not supported). Never logs request bodies or raw
secrets.
