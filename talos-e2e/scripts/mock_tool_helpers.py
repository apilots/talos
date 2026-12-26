"""Shared structured tool-result validation and request preamble helpers for functional mock handlers."""

from __future__ import annotations

import json
import re
from typing import Any, Callable

from mock_common import (
    _auxiliary_inner_reply,
    _offered_tool_names,
    _request_meta,
)

HandlerResult = tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]


def require_tool(case_id: str, body: dict[str, Any], tool_name: str) -> None:
    if tool_name not in _offered_tool_names(body):
        raise AssertionError(f"{case_id}: tool {tool_name!r} was not offered")


def require_match(case_id: str, pattern: str, text: str, label: str) -> str:
    match = re.search(pattern, text)
    if not match:
        raise AssertionError(f"{case_id}: missing expected {label}")
    return match.group(1)


def start_stream_request(case_id: str, req: dict[str, Any]) -> tuple[str, dict[str, Any], str, dict[str, Any] | None]:
    """Validate routed request metadata, handle auxiliary inner calls, and enforce streaming."""
    path, body, model = _request_meta(req)
    auxiliary = _auxiliary_inner_reply(body)
    if auxiliary is not None:
        return path, body, model, auxiliary[1]
    if not body.get("stream"):
        raise AssertionError(f"{case_id}: unexpected non-streaming request path={path!r} model={model!r}")
    return path, body, model, None


def parse_tool_json(case_id: str, output: str) -> dict[str, Any]:
    try:
        parsed = json.loads(output)
    except ValueError as exc:
        raise AssertionError(f"{case_id}: tool result is not valid JSON") from exc
    if not isinstance(parsed, dict):
        raise AssertionError(f"{case_id}: tool result JSON must be an object")
    return parsed


def assert_tool_ok(case_id: str, output: str | dict[str, Any]) -> dict[str, Any]:
    data = output if isinstance(output, dict) else parse_tool_json(case_id, output)
    if data.get("ok") is False or isinstance(data.get("error"), dict):
        raise AssertionError(f"{case_id}: tool returned an error envelope")
    return data


def assert_tool_error(
    case_id: str,
    output: str,
    *,
    error_kind: str | None = None,
    message_contains: str | None = None,
) -> dict[str, Any]:
    data = parse_tool_json(case_id, output)
    error = data.get("error")
    if data.get("ok") is not False or not isinstance(error, dict):
        raise AssertionError(f"{case_id}: expected tool error envelope with ok=false")
    if error_kind is not None and error.get("error_kind") != error_kind:
        raise AssertionError(f"{case_id}: expected error_kind={error_kind!r}, got {error.get('error_kind')!r}")
    message = str(error.get("message") or "")
    if message_contains is not None and message_contains.lower() not in message.lower():
        raise AssertionError(f"{case_id}: tool error message missing expected phrase {message_contains!r}")
    return error


def assert_bash_ok(case_id: str, output: str | dict[str, Any]) -> str:
    data = assert_tool_ok(case_id, output)
    if data.get("type") != "bash_output" or data.get("status") != "completed" or data.get("exit_code") != 0:
        raise AssertionError(
            f"{case_id}: expected completed Bash exit_code=0, got type={data.get('type')!r} "
            f"status={data.get('status')!r} exit_code={data.get('exit_code')!r}"
        )
    stdout = data.get("stdout")
    if not isinstance(stdout, str):
        raise AssertionError(f"{case_id}: Bash output missing string stdout")
    return stdout


def assert_file_read_ok(case_id: str, output: str | dict[str, Any], expected_suffix: str | None = None) -> tuple[str, str]:
    data = assert_tool_ok(case_id, output)
    if data.get("type") != "file_read":
        raise AssertionError(f"{case_id}: expected file_read result, got {data.get('type')!r}")
    path = data.get("path")
    content = data.get("content")
    if not isinstance(path, str) or not path or not isinstance(content, str):
        raise AssertionError(f"{case_id}: file_read result missing path or content")
    if expected_suffix and not path.endswith(expected_suffix):
        raise AssertionError(f"{case_id}: file_read path does not end with {expected_suffix!r}")
    return path, content


def assert_diff_ok(case_id: str, output: str | dict[str, Any], expected_suffix: str | None = None) -> dict[str, Any]:
    data = assert_tool_ok(case_id, output)
    files = data.get("files")
    if data.get("type") != "diff" or not isinstance(files, list) or not files:
        raise AssertionError(f"{case_id}: expected non-empty diff result, got {data.get('type')!r}")
    if expected_suffix:
        matched = any(
            isinstance(entry, dict) and isinstance(entry.get("path"), str) and entry["path"].endswith(expected_suffix)
            for entry in files
        )
        if not matched:
            raise AssertionError(f"{case_id}: diff result missing expected path suffix {expected_suffix!r}")
    return data


def assert_tool_search_match(case_id: str, output: str | dict[str, Any], public_name: str) -> dict[str, Any]:
    data = assert_tool_ok(case_id, output)
    value = data.get("value") if data.get("type") == "json" else None
    matches = value.get("matches") if isinstance(value, dict) else None
    if not isinstance(matches, list):
        raise AssertionError(f"{case_id}: ToolSearch result missing json matches list")
    matched = next(
        (
            entry
            for entry in matches
            if isinstance(entry, dict)
            and entry.get("public_name") == public_name
            and entry.get("available") is True
        ),
        None,
    )
    if matched is None:
        raise AssertionError(f"{case_id}: ToolSearch result missing available match {public_name!r}")
    return matched


def assert_question_answer(
    case_id: str,
    output: str | dict[str, Any],
    *,
    answer_type: str,
    expected_value: str,
) -> dict[str, Any]:
    data = assert_tool_ok(case_id, output)
    value = data.get("value") if data.get("type") == "json" else None
    answer = value.get("answer") if isinstance(value, dict) else None
    if not isinstance(answer, dict) or answer.get("type") != answer_type:
        raise AssertionError(f"{case_id}: expected AskUserQuestion answer type {answer_type!r}")
    if answer_type == "selectedOption":
        if answer.get("optionId") != expected_value:
            raise AssertionError(f"{case_id}: expected selectedOption {expected_value!r}")
    elif answer_type == "freeForm":
        if answer.get("text") != expected_value:
            raise AssertionError(f"{case_id}: expected freeForm text {expected_value!r}")
    else:
        raise AssertionError(f"{case_id}: unsupported answer_type {answer_type!r}")
    return answer
