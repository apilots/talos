"""Scenario-specific MockLlmServer handlers for mock-migrated E2E cases."""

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


def _scripted_chat_handler(
    case_id: str,
    steps: list[tuple[str, str]],
    *,
    require_title: bool = False,
) -> tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]:
    state = {"turn": 0, "title_calls": 0}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        path, body, model = _request_meta(req)
        auxiliary = _auxiliary_inner_reply(body)
        if auxiliary is not None:
            kind, reply = auxiliary
            if kind == "title":
                state["title_calls"] += 1
            return reply

        if not body.get("stream"):
            raise AssertionError(
                f"{case_id}: unexpected non-streaming request path={path!r} model={model!r}"
            )
        step_index = state["turn"]
        if step_index >= len(steps):
            raise AssertionError(
                f"{case_id}: unexpected extra turn #{step_index + 1} path={path!r} model={model!r}"
            )
        marker, reply_text = steps[step_index]
        user_texts = _role_texts(body, "user")
        if not user_texts or marker not in user_texts[-1]:
            raise AssertionError(
                f"{case_id}: turn #{step_index + 1} missing expected marker {marker!r} "
                f"(path={path!r} model={model!r})"
            )
        state["turn"] += 1
        return {"text": reply_text}

    def verify() -> list[str]:
        errors: list[str] = []
        if state["turn"] != len(steps):
            errors.append(
                f"{case_id}: expected {len(steps)} chat turn(s), received {state['turn']}"
            )
        if require_title and state["title_calls"] < 1:
            errors.append(f"{case_id}: expected at least 1 inner-model title request, received 0")
        return errors

    return handler, verify


def _bash_tool_handler(
    case_id: str,
    expected_turns: int,
) -> tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]:
    state: dict[str, Any] = {"completed_turns": 0, "pending_call_id": None}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        path, body, model = _request_meta(req)
        auxiliary = _auxiliary_inner_reply(body)
        if auxiliary is not None:
            return auxiliary[1]

        if not body.get("stream"):
            raise AssertionError(
                f"{case_id}: unexpected non-streaming request path={path!r} model={model!r}"
            )

        messages = body.get("messages") if isinstance(body.get("messages"), list) else []
        last_user_idx = max(
            (i for i, msg in enumerate(messages) if isinstance(msg, dict) and msg.get("role") == "user"),
            default=-1,
        )
        tail = messages[last_user_idx + 1 :] if last_user_idx >= 0 else []
        tool_results = [
            msg for msg in tail if isinstance(msg, dict) and msg.get("role") == "tool"
        ]

        if not tool_results:
            if state["pending_call_id"] is not None:
                raise AssertionError(
                    f"{case_id}: new turn arrived before tool result for {state['pending_call_id']!r}"
                )
            if state["completed_turns"] >= expected_turns:
                raise AssertionError(
                    f"{case_id}: unexpected extra Bash turn #{state['completed_turns'] + 1} "
                    f"(path={path!r} model={model!r})"
                )
            if "Bash" not in _offered_tool_names(body):
                raise AssertionError(
                    f"{case_id}: Bash tool was not offered (path={path!r} model={model!r})"
                )
            last_user_text = _message_text(messages[last_user_idx].get("content")) if last_user_idx >= 0 else ""
            if "Bash" not in last_user_text or "ls" not in last_user_text:
                raise AssertionError(
                    f"{case_id}: turn #{state['completed_turns'] + 1} missing Bash/ls prompt marker "
                    f"(path={path!r} model={model!r})"
                )
            call_id = f"call_bash_{state['completed_turns'] + 1}"
            state["pending_call_id"] = call_id
            return {"tool": {"id": call_id, "name": "Bash", "arguments": {"command": "ls"}}}

        expected_id = state["pending_call_id"]
        if expected_id is None:
            raise AssertionError(
                f"{case_id}: unexpected tool result without pending call (path={path!r} model={model!r})"
            )
        matched = next(
            (msg for msg in tool_results if msg.get("tool_call_id") == expected_id),
            None,
        )
        if matched is None:
            raise AssertionError(
                f"{case_id}: missing matching tool_call_id {expected_id!r} (path={path!r} model={model!r})"
            )
        tool_output = _message_text(matched.get("content")).strip()
        if not tool_output:
            raise AssertionError(
                f"{case_id}: empty Bash tool result for {expected_id!r} (path={path!r} model={model!r})"
            )
        state["pending_call_id"] = None
        state["completed_turns"] += 1
        return {"text": f"<tool_output>{tool_output}</tool_output>"}

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(
                f"{case_id}: Bash tool call {state['pending_call_id']!r} never received a tool result"
            )
        if state["completed_turns"] != expected_turns:
            errors.append(
                f"{case_id}: expected {expected_turns} completed Bash turn(s), got {state['completed_turns']}"
            )
        return errors

    return handler, verify


HANDLERS: dict[str, HandlerFactory] = {
    "02_session_lifecycle": lambda: _scripted_chat_handler(
        "02_session_lifecycle",
        [("SESSION_READY", "SESSION_READY")],
    ),
    "03_messages_http_sse": lambda: _scripted_chat_handler(
        "03_messages_http_sse",
        [("one short sentence", "This is a deterministic short sentence.")] * 4,
        require_title=True,
    ),
    "05_cli/full_flow": lambda: _scripted_chat_handler(
        "05_cli/full_flow",
        [("hello from cli scenario", "MOCK_CLI_FULL_FLOW_PRIMARY_REPLY_OK")],
    ),
    "05_cli/bilingual_chat": lambda: _scripted_chat_handler(
        "05_cli/bilingual_chat",
        [
            ("english-ok", "This is a short response with english-ok."),
            ("中文通过", "这是一句简短的中文回复，中文通过。"),
        ],
    ),
    "06_tools/cli_bash": lambda: _bash_tool_handler("06_tools/cli_bash", expected_turns=1),
    "06_tools/http_bash": lambda: _bash_tool_handler("06_tools/http_bash", expected_turns=2),
}


def has_handler(case_id: str) -> bool:
    return case_id.removesuffix(".sh") in HANDLERS


def create_handler(case_id: str) -> tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]:
    key = case_id.removesuffix(".sh")
    factory = HANDLERS.get(key)
    if factory is None:
        raise ValueError(f"No mock LLM handler registered for case: {key}")
    return factory()
