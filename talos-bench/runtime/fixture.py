"""A local deterministic Chat Completions endpoint for benchmark fixtures."""

from contextlib import contextmanager
import json
from pathlib import Path
import sys

_HERE = Path(__file__).resolve()
_CANDIDATES = [_HERE.parent]
if len(_HERE.parents) > 2:
    _CANDIDATES.append(_HERE.parents[2] / "talos-rs/crates/common/llm/mock/python")
for _candidate in _CANDIDATES:
    if (_candidate / "mockllm.py").is_file() and str(_candidate) not in sys.path:
        sys.path.insert(0, str(_candidate))
        break
from mockllm import MockLlmServer

USAGE = {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}


def tool_responses(request):
    return [message for message in request["messages"] if message["role"] == "tool"]


@contextmanager
def model_config(model, respond, *, tool_reasoning_chunks=()):
    def handle(req):
        if req["headers"].get("authorization") != "Bearer fixture":
            return {"status": 401, "json": {"error": "Unexpected fixture credential"}}
        body = req["body"]
        if req["path"] != "/v1/chat/completions" or body.get("model") != model:
            return {"status": 400, "json": {"error": "Unexpected fixture endpoint or model"}}
        if not body.get("stream"):
            # The same fixture model also serves title and memory requests.
            try:
                auxiliary_input = json.loads(body["messages"][-1]["content"])
            except (TypeError, json.JSONDecodeError):
                auxiliary_input = None
            is_memory_reflection = isinstance(auxiliary_input, dict) and "currentMemory" in auxiliary_input
            content = json.dumps({"operation": "noop"}) if is_memory_reflection else "Benchmark"
            return {"text": content}
        response = respond(body)
        delta = {"role": "assistant"}
        if isinstance(response, str):
            delta["content"] = response
            finish = "stop"
        else:
            name, arguments = response
            delta["tool_calls"] = [{
                "index": 0, "id": f"fixture_call_{len(tool_responses(body))}", "type": "function",
                "function": {"name": name, "arguments": json.dumps(arguments)},
            }]
            finish = "tool_calls"
        fragments = tool_reasoning_chunks if finish == "tool_calls" else ()
        changes = [({"reasoning_content": fragment}, None) for fragment in fragments]
        events = []
        for change, reason in [*changes, (delta, None), ({}, finish)]:
            chunk = {"id": "fixture", "object": "chat.completion.chunk", "created": 1,
                     "model": model, "choices": [{"index": 0, "delta": change, "finish_reason": reason}]}
            if reason:
                chunk["usage"] = USAGE
            events.append(chunk)
        return {"sse": events}

    with MockLlmServer(handle) as server:
        yield {
            "provider": "fixture", "model": model,
            "custom_providers": {"fixture": {
                "name": "Benchmark fixture", "protocol": "chat", "api_key": "fixture",
                "base_url": f"{server.url}/v1",
                "models": [{"id": model, "name": model, "context_window": 32768}],
            }},
        }
