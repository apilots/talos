"""Scenario-specific MockLlmServer handlers for mock-migrated E2E cases."""

from __future__ import annotations

from typing import Any, Callable

from mock_computers import HANDLERS as COMPUTER_HANDLERS
from mock_common import (
    HandlerFactory,
    _auxiliary_inner_reply,
    _match_tool_result,
    _offered_tool_names,
    _request_meta,
    _role_texts,
    _tail_tool_results,
)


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

        last_user_text, tool_results = _tail_tool_results(body)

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
        tool_output = _match_tool_result(case_id, tool_results, expected_id).strip()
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


from mock_functional import HANDLERS as FUNCTIONAL_HANDLERS

HANDLERS: dict[str, HandlerFactory] = {
    **FUNCTIONAL_HANDLERS,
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
    "09_app_server/sdk_stdio": lambda: _scripted_chat_handler(
        "09_app_server/sdk_stdio", [("Answer exactly: ts-sdk-app-server-ok", "ts-sdk-app-server-ok")],
    ),
    "06_tools/cli_bash": lambda: _bash_tool_handler("06_tools/cli_bash", expected_turns=1),
    "06_tools/http_bash": lambda: _bash_tool_handler("06_tools/http_bash", expected_turns=2),
}
HANDLERS.update(COMPUTER_HANDLERS)


def has_handler(case_id: str) -> bool:
    return case_id.removesuffix(".sh") in HANDLERS


def create_handler(case_id: str) -> tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]:
    key = case_id.removesuffix(".sh")
    factory = HANDLERS.get(key)
    if factory is None:
        raise ValueError(f"No mock LLM handler registered for case: {key}")
    return factory()
