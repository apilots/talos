"""Shared helpers for scenario-specific MockLlmServer handlers."""

from __future__ import annotations

from typing import Any, Callable


TITLE_PROMPT_MARKER = "Generate a concise session title"
MEMORY_REFLECTION_MARKER = (
    "Decide whether this completed primary-agent Turn contains durable information "
    "that should change User Workspace Memory."
)

HandlerFactory = Callable[[], tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]]


def _message_text(content: Any) -> str:
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = [
            part["text"]
            for part in content
            if isinstance(part, dict) and isinstance(part.get("text"), str)
        ]
        return "\n".join(parts)
    return ""


def _role_texts(body: dict[str, Any], role: str) -> list[str]:
    messages = body.get("messages")
    if not isinstance(messages, list):
        return []
    return [
        _message_text(msg.get("content"))
        for msg in messages
        if isinstance(msg, dict) and msg.get("role") == role
    ]


def _offered_tool_names(body: dict[str, Any]) -> set[str]:
    names: set[str] = set()
    tools = body.get("tools")
    if not isinstance(tools, list):
        return names
    for tool in tools:
        if not isinstance(tool, dict):
            continue
        func = tool.get("function")
        if isinstance(func, dict) and isinstance(func.get("name"), str):
            names.add(func["name"])
        elif isinstance(tool.get("name"), str):
            names.add(tool["name"])
    return names


def _request_meta(req: dict[str, Any]) -> tuple[str, dict[str, Any], str]:
    path = str(req.get("path") or "")
    body = req.get("body") if isinstance(req.get("body"), dict) else {}
    model = str(body.get("model") or "")
    if not path.startswith("/") or not model:
        raise AssertionError(f"invalid routed model request: path={path!r} model={model!r}")
    return path, body, model


def _auxiliary_inner_reply(body: dict[str, Any]) -> tuple[str, dict[str, Any]] | None:
    if body.get("stream"):
        return None
    system_texts = _role_texts(body, "system")
    if any(TITLE_PROMPT_MARKER in text for text in system_texts):
        return "title", {"text": "Mock E2E Session"}
    if any(MEMORY_REFLECTION_MARKER in text for text in system_texts):
        return "reflection", {"text": '{"operation":"noop"}'}
    return None


def _tail_tool_results(body: dict[str, Any]) -> tuple[str, list[dict[str, Any]]]:
    """Return the last user text and tool messages from that turn only."""
    user_text = ""
    results = []
    seen_user = False
    for message in body.get("messages") or []:
        if not isinstance(message, dict):
            continue
        if message.get("role") == "user":
            seen_user = True
            user_text = _message_text(message.get("content"))
            results.clear()
        elif seen_user and message.get("role") == "tool":
            results.append(message)
    return user_text, results


def _match_tool_result(case_id: str, tool_results: list[dict[str, Any]], expected_id: str) -> str:
    """Require a nonempty result for the actual tool call ID."""
    if expected_id:
        for result in tool_results:
            if result.get("tool_call_id") == expected_id:
                text = _message_text(result.get("content"))
                if text.strip():
                    return text
                raise AssertionError(f"{case_id}: empty tool result")
    raise AssertionError(f"{case_id}: missing matching tool result")
