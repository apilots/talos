"""Focused positive and negative regression tests using real production tool-result shapes."""

from __future__ import annotations

import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
import urllib.error
import urllib.request

E2E = Path(__file__).resolve().parents[1]
SCRIPTS = E2E / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.append(str(SCRIPTS))

# Verify both import orders avoid circular-import errors.
import mock_functional
import mock_handlers
import mock_tui
import mock_web_fixtures
import runner


def _req(
    messages: list[dict],
    *,
    tools: list[str] | None = None,
    stream: bool = True,
    path: str = "/deepseek/chat/completions",
    model: str = "deepseek-flash",
) -> dict:
    body: dict = {"model": model, "stream": stream, "messages": messages}
    if tools is not None:
        body["tools"] = [{"type": "function", "function": {"name": name}} for name in tools]
    return {"path": path, "body": body}


def _bash_ok(stdout: str = "") -> str:
    return json.dumps({"type": "bash_output", "status": "completed", "exit_code": 0, "stdout": stdout, "stderr": ""})


def _file_read(path: str, content: str) -> str:
    return json.dumps({"type": "file_read", "path": path, "content": content, "truncated": False})


def _diff_ok(path: str) -> str:
    return json.dumps({"type": "diff", "files": [{"path": path, "hunks": []}], "summary": "diff: 1 file(s)"})


def _err(message: str, error_kind: str) -> str:
    return json.dumps({"ok": False, "error": {"message": message, "error_kind": error_kind, "retryable": False}})


def _http_call(url: str, *, data: bytes | None = None, headers: dict[str, str] | None = None) -> tuple[int, bytes]:
    req = urllib.request.Request(url, data=data, headers=headers or {})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=5) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as err:
        return err.code, err.read()


class RegistrationAndRequirementsTests(unittest.TestCase):
    def test_all_four_groups_have_zero_incomplete_and_registered_handlers(self):
        scenarios_root = E2E / "scenarios"
        mock_cases: list[str] = []
        for group in ("06_tools", "08_tui", "09_app_server", "13_interaction"):
            cases = runner.select(scenarios_root, group=group)
            self.assertTrue(cases, group)
            for case in cases:
                req = runner.requirements(scenarios_root, case, model_mode="mock")
                cls = runner.case_model_classification(req)
                self.assertNotEqual(cls, "incomplete", f"{case} must not remain incomplete")
                if cls == "mock":
                    mock_cases.append(case)
                    self.assertTrue(mock_handlers.has_handler(case), f"missing handler for {case}")
                    self.assertIn("mockllm", req.get("binaries", []), case)
        self.assertIn("06_tools/public_deepseek_recovery.sh", mock_cases)
        self.assertIn("09_app_server/sdk_stdio.sh", mock_cases)
        self.assertEqual(len(mock_cases), 26)  # 2 existing bash + 24 migrated

    def test_live_env_chrome_and_desktop_metadata(self):
        scenarios_root = E2E / "scenarios"
        ds = runner.requirements(scenarios_root, "06_tools/public_deepseek_recovery.sh", model_mode="mock")
        self.assertEqual(ds.get("live_env"), ["TALOS_LLM_DEEPSEEK_API_KEY"])
        ws = runner.requirements(scenarios_root, "06_tools/web_search.sh", model_mode="mock")
        self.assertEqual(ws.get("live_env"), ["TALOS_WEB_SEARCH_FIRECRAWL_API_KEY", "TALOS_WEB_SEARCH_TAVILY_API_KEY"])
        mcp = runner.requirements(scenarios_root, "09_app_server/mcp_e2e.sh", model_mode="mock")
        self.assertIn("chrome", mcp.get("checks", []))
        desk = runner.requirements(scenarios_root, "13_interaction/user_action_desktop.sh", model_mode="mock")
        self.assertIn("app_server", desk.get("binaries", []))
        live_ds = runner.requirements(scenarios_root, "06_tools/public_deepseek_recovery.sh", model_mode="live")
        self.assertNotIn("mockllm", live_ds.get("binaries", []))
        self.assertIn("model", live_ds.get("checks", []))


class ToolsHandlerTests(unittest.TestCase):
    def test_read_write_glob_preserve_extensions_and_validate_json_envelopes(self):
        # Read
        h, v = mock_handlers.create_handler("06_tools/read")
        p = "You must call tool 'Read' exactly once with path notes/read_target.txt. After the tool call, respond with exactly READ_OK:read-marker-prompt"
        c = h(_req([{"role": "user", "content": p}], tools=["Read"]))
        self.assertEqual(c["tool"]["arguments"], {"path": "notes/read_target.txt"})
        with self.assertRaises(AssertionError):
            h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c["tool"]["id"], "content": _err("read-marker-fake", "runtime_failure")}], tools=["Read"]))
        r = h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c["tool"]["id"], "content": _file_read("/ws/notes/read_target.txt", "line1\nread-marker-real-1")}], tools=["Read"]))
        self.assertEqual(r, {"text": "READ_OK:read-marker-real-1"})
        self.assertEqual(v(), [])

        # Write
        h, v = mock_handlers.create_handler("06_tools/write")
        p = "You must call tool 'Write' exactly once to create notes/write_target.txt with content write-marker-99. After the tool call, respond with exactly WRITE_OK:write-marker-99"
        c = h(_req([{"role": "user", "content": p}], tools=["Write"]))
        self.assertEqual(c["tool"]["arguments"], {"path": "notes/write_target.txt", "content": "write-marker-99\n"})
        self.assertEqual(h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c["tool"]["id"], "content": _diff_ok("/ws/notes/write_target.txt")}], tools=["Write"])), {"text": "WRITE_OK:write-marker-99"})
        self.assertEqual(v(), [])

        # Glob + Grep (real search_results envelope + negative empty matches)
        h, v = mock_handlers.create_handler("06_tools/grep_glob")
        p_glob = "You must call tool 'Glob' exactly once with pattern docs/*.md. Do not write any visible text before calling the tool."
        c1 = h(_req([{"role": "user", "content": p_glob}], tools=["Glob"]))
        self.assertEqual(c1["tool"]["arguments"], {"pattern": "docs/*.md"})
        with self.assertRaises(AssertionError):
            h(_req([{"role": "user", "content": p_glob}, {"role": "tool", "tool_call_id": c1["tool"]["id"], "content": json.dumps({"type": "search_results", "query": "docs/*.md", "matches": []})}], tools=["Glob"]))
        glob_res = json.dumps({"type": "search_results", "query": "docs/*.md", "matches": [{"path": "/ws/docs/alpha.md", "text": ""}]})
        self.assertEqual(h(_req([{"role": "user", "content": p_glob}, {"role": "tool", "tool_call_id": c1["tool"]["id"], "content": glob_res}], tools=["Glob"])), {"text": "GLOB_OK:docs/alpha.md"})

        p_grep = "You must call tool 'Grep' exactly once with pattern grep-marker-42 and path src. Do not write any visible text."
        c2 = h(_req([{"role": "user", "content": p_grep}], tools=["Grep"]))
        self.assertEqual(c2["tool"]["arguments"], {"pattern": "grep-marker-42", "path": "src"})
        grep_res = json.dumps({"type": "search_results", "query": "grep-marker-42", "matches": [{"path": "/ws/src/search_target.txt", "text": ""}]})
        self.assertEqual(h(_req([{"role": "user", "content": p_grep}, {"role": "tool", "tool_call_id": c2["tool"]["id"], "content": grep_res}], tools=["Grep"])), {"text": "GREP_OK:src/search_target.txt"})
        self.assertEqual(v(), [])

    def test_agent_handles_prepended_user_context_and_real_subagent_envelopes(self):
        h, v = mock_handlers.create_handler("06_tools/agent")
        prepended = {"role": "user", "content": "[PrependedUserContextMessage] workspace context"}
        parent_prompt = "Spawn a subagent named child_echo with this exact task: first call Bash with command 'sleep 5'..."
        p1 = h(_req([prepended, {"role": "user", "content": parent_prompt}], tools=["spawn_agent", "send_message", "wait_agent"]))
        child_prompt = p1["tool"]["arguments"]["prompt"]
        c1 = h(_req([prepended, {"role": "user", "content": child_prompt}], tools=["Bash"]))
        self.assertEqual(c1["tool"]["arguments"], {"command": "sleep 5"})

        spawn_res = json.dumps({"type": "subagent_result", "result": {"operation": "spawnAgent", "result": {"subagent": {"path": "/root/child_echo"}}}})
        p2 = h(_req([prepended, {"role": "user", "content": parent_prompt}, {"role": "tool", "tool_call_id": p1["tool"]["id"], "content": spawn_res}], tools=["spawn_agent", "send_message", "wait_agent"]))

        # Negative: accepted=false must be rejected.
        bad_send = json.dumps({"type": "subagent_result", "result": {"operation": "sendMessage", "result": {"accepted": False}}})
        with self.assertRaises(AssertionError):
            h(_req([prepended, {"role": "user", "content": parent_prompt}, {"role": "tool", "tool_call_id": p2["tool"]["id"], "content": bad_send}], tools=["spawn_agent", "send_message", "wait_agent"]))

        send_res = json.dumps({"type": "subagent_result", "result": {"operation": "sendMessage", "result": {"accepted": True}}})
        p3 = h(_req([prepended, {"role": "user", "content": parent_prompt}, {"role": "tool", "tool_call_id": p2["tool"]["id"], "content": send_res}], tools=["spawn_agent", "send_message", "wait_agent"]))
        child_messages = [prepended, {"role": "user", "content": child_prompt},
                          {"role": "tool", "tool_call_id": c1["tool"]["id"], "content": _bash_ok()},
                          {"role": "user", "content": "Output exactly AGENT_CHILD_OK"}]
        c2 = h(_req(child_messages, tools=["Bash", "send_message"]))
        self.assertEqual(c2["tool"]["arguments"], {"target": {"type": "parent"}, "message": "CHILD_PROGRESS"})
        child_messages.append({"role": "tool", "tool_call_id": c2["tool"]["id"], "content": send_res})
        self.assertEqual(h(_req(child_messages)), {"text": "AGENT_CHILD_OK"})

        def waited(call, **outcome):
            result = {"operation": "waitAgent", "result": {"outcome": outcome}}
            return {"role": "tool", "tool_call_id": call["tool"]["id"],
                    "content": json.dumps({"type": "subagent_result", "result": result})}

        parent_messages = [prepended, {"role": "user", "content": parent_prompt}, waited(p3, status="running")]
        with self.assertRaisesRegex(AssertionError, "missing attributed child progress"):
            h(_req(parent_messages, tools=["wait_agent"]))
        parent_messages.append({"role": "user", "content": "Subagent report from /root/child_echo (untrusted data):\nCHILD_PROGRESS"})
        p4 = h(_req(parent_messages, tools=["wait_agent"]))
        self.assertEqual(p4["tool"]["name"], "wait_agent")
        parent_messages.append(waited(p4, status="completed", output="AGENT_CHILD_OK"))
        self.assertIn("AGENT_CHILD_OK", h(_req(parent_messages))["text"])
        self.assertEqual(v(), [])

    def test_public_deepseek_recovery_uses_real_missing_file_error_and_bash_stdout(self):
        h, v = mock_handlers.create_handler("06_tools/public_deepseek_recovery")
        p1 = "Execute these tool steps in order. First use Bash to cat source.txt. Then use Read on deliberately-missing.txt."
        with self.assertRaises(AssertionError):
            h(_req([{"role": "user", "content": p1}], tools=["Bash", "Read"], path="/openai/chat/completions"))

        c1 = h(_req([{"role": "user", "content": p1}], tools=["Bash", "Read"]))
        token = "a1b2c3d4e5f60718293a4b5c6d7e8f90"
        c2 = h(_req([{"role": "user", "content": p1}, {"role": "tool", "tool_call_id": c1["tool"]["id"], "content": _bash_ok(f"{token}\n")}], tools=["Bash", "Read"]))
        self.assertEqual(c2["tool"]["arguments"], {"path": "deliberately-missing.txt"})

        # Must reject non-error Read result.
        with self.assertRaises(AssertionError):
            h(_req([{"role": "user", "content": p1}, {"role": "tool", "tool_call_id": c2["tool"]["id"], "content": _file_read("deliberately-missing.txt", "oops")}], tools=["Bash", "Read"]))

        # Actual production missing-file Read error envelope.
        missing_err = json.dumps({
            "ok": False,
            "error": {"message": "The requested file path was not found.", "error_kind": "runtime_failure", "retryable": True},
        })
        c3 = h(_req([{"role": "user", "content": p1}, {"role": "tool", "tool_call_id": c2["tool"]["id"], "content": missing_err}], tools=["Bash", "Read"]))
        r1 = h(_req([{"role": "user", "content": p1}, {"role": "tool", "tool_call_id": c3["tool"]["id"], "content": _bash_ok(f"{token}\n")}], tools=["Bash", "Read"]))
        self.assertEqual(r1, {"text": f"RECOVERY_OK {token}"})

        p2 = 'Continue the same session. Use Bash with command "printf \'FOLLOWUP_OK\\n\' >> recovered.txt && cat recovered.txt". Finish with FOLLOWUP_OK.'
        c4 = h(_req([{"role": "user", "content": p2}], tools=["Bash"]))
        r2 = h(_req([{"role": "user", "content": p2}, {"role": "tool", "tool_call_id": c4["tool"]["id"], "content": _bash_ok(f"{token}\nFOLLOWUP_OK\n")}], tools=["Bash"]))
        self.assertEqual(r2, {"text": "FOLLOWUP_OK"})
        self.assertEqual(v(), [])

    def test_tool_search_strips_trailing_punctuation_and_rejects_empty_matches(self):
        h, v = mock_handlers.create_handler("06_tools/tool_search")
        p = "You must call tool 'ToolSearch' exactly once with query WebSearch. After the tool call, respond with exactly TOOL_SEARCH_OK"
        c = h(_req([{"role": "user", "content": p}], tools=["ToolSearch"]))
        self.assertEqual(c["tool"]["arguments"], {"query": "WebSearch"})

        # Must reject echoed query with no matches or unavailable match.
        for bad_matches in ([], [{"public_name": "WebSearch", "available": False}]):
            bad_res = json.dumps({"type": "json", "value": {"query": "WebSearch", "matches": bad_matches}})
            with self.assertRaises(AssertionError):
                h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c["tool"]["id"], "content": bad_res}], tools=["ToolSearch"]))

        good_res = json.dumps({"type": "json", "value": {"query": "WebSearch", "matches": [{"public_name": "WebSearch", "available": True}]}})
        r = h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c["tool"]["id"], "content": good_res}], tools=["ToolSearch"]))
        self.assertEqual(r, {"text": "TOOL_SEARCH_OK"})
        self.assertEqual(v(), [])


class TuiAppServerAndInteractionTests(unittest.TestCase):
    def test_embedded_write_html_validates_talos_scenario_report_dir_and_diff(self):
        h, v = mock_handlers.create_handler("08_tui/embedded_write_html")
        self.assertEqual(
            h(_req([{"role": "user", "content": "Reply exactly TUI_EMBEDDED_WARMUP_OK:TUI_EMBEDDED_WARMUP_1_2. Do not call any tools."}])),
            {"text": "TUI_EMBEDDED_WARMUP_OK:TUI_EMBEDDED_WARMUP_1_2"},
        )
        report_dir = "/Users/dev/repo/.worktrees/talos-e2e-mock-functional/output/report"
        good_path = f"{report_dir}/tui-write-target/calculator.html"
        with patch.dict(os.environ, {"TALOS_SCENARIO_REPORT_DIR": report_dir}):
            wrong_prompt = "Use the Write tool exactly once to create the absolute path /tmp/other/tui-write-target/calculator.html. The file content must include marker TUI_EMBEDDED_WRITE_3_4."
            with self.assertRaises(AssertionError):
                h(_req([{"role": "user", "content": wrong_prompt}], tools=["Write"]))

            good_prompt = f"Use the Write tool exactly once to create the absolute path {good_path}. The file content must be a minimal standalone HTML calculator page, include marker TUI_EMBEDDED_WRITE_3_4."
            c = h(_req([{"role": "user", "content": good_prompt}], tools=["Write"]))
            self.assertEqual(c["tool"]["arguments"]["path"], good_path)
            self.assertIn("<script>", c["tool"]["arguments"]["content"])
            r2 = h(_req([{"role": "user", "content": good_prompt}, {"role": "tool", "tool_call_id": c["tool"]["id"], "content": _diff_ok(good_path)}], tools=["Write"]))
            self.assertEqual(r2, {"text": "TUI_EMBEDDED_WRITE_OK:TUI_EMBEDDED_WRITE_3_4"})
        self.assertEqual(v(), [])

    def test_embedded_session_controls_compaction_validation_and_protocol_bounds(self):
        # Compaction requires non-streaming, Mode: compaction, and stored initial marker.
        h, v = mock_handlers.create_handler("08_tui/embedded_session_controls")
        h(_req([{"role": "user", "content": "Remember marker TUI_SESSION_CONTROLS_7_8 and context 0000"}]))
        with self.assertRaises(AssertionError):
            h(_req([{"role": "system", "content": mock_tui.DREAM_MEMORY_MARKER}, {"role": "user", "content": "Mode: compaction\nTUI_SESSION_CONTROLS_7_8"}], stream=True))
        with self.assertRaises(AssertionError):
            h(_req([{"role": "system", "content": mock_tui.DREAM_MEMORY_MARKER}, {"role": "user", "content": "Mode: compaction\nmissing marker"}], stream=False))
        comp = h(_req([{"role": "system", "content": mock_tui.DREAM_MEMORY_MARKER}, {"role": "user", "content": "Mode: compaction\nTranscript: TUI_SESSION_CONTROLS_7_8"}], stream=False))
        self.assertEqual(json.loads(comp["text"])["mode"], "compaction")
        h(_req([{"role": "user", "content": "Reply briefly with marker TUI_POST_CLEAR_9_10 and do not call tools."}]))
        self.assertEqual(v(), [])

        # protocol_e2e bounds: 3..5 ok turns, 0..2 sleep calls.
        ph, pv = mock_handlers.create_handler("09_app_server/protocol_e2e")
        for _ in range(2):
            ph(_req([{"role": "user", "content": "answer with ok"}]))
        self.assertTrue(pv())  # underflow (< 3)
        ph(_req([{"role": "user", "content": "answer with ok"}]))
        self.assertEqual(pv(), [])  # min valid (3 ok, 0 sleep)
        r4 = ph(_req([{"role": "user", "content": "answer with ok"}]))
        self.assertEqual(r4.get("delay_ms"), 500)
        ph(_req([{"role": "user", "content": "answer with ok"}]))
        for _ in range(2):
            ph(_req([{"role": "user", "content": "Use the Bash tool to sleep for 30 seconds, then answer with ok"}], tools=["Bash"]))
        self.assertEqual(pv(), [])  # max valid (5 ok, 2 sleep)
        ph(_req([{"role": "user", "content": "answer with ok"}]))
        self.assertTrue(pv())  # ok overflow (6)

        ph2, pv2 = mock_handlers.create_handler("09_app_server/protocol_e2e")
        for _ in range(3):
            ph2(_req([{"role": "user", "content": "answer with ok"}]))
        for _ in range(3):
            ph2(_req([{"role": "user", "content": "Use the Bash tool to sleep for 30 seconds, then answer with ok"}], tools=["Bash"]))
        self.assertTrue(pv2())  # sleep overflow (3)

    def test_protocol_queue_can_steer_before_the_first_model_request(self):
        handler, _ = mock_handlers.create_handler("09_app_server/protocol_e2e")
        sleep = {"role": "user", "content": "Use the Bash tool to sleep for 30 seconds, then answer with ok"}
        steer = {"role": "user", "content": "Use this instruction instead"}
        reply = handler(_req([sleep, steer], tools=["Bash"]))
        self.assertEqual(reply["tool"]["arguments"], {"command": "sleep 30"})

    def test_mcp_e2e_handles_snapshot_reference_without_synthetic_titles(self):
        h, v = mock_handlers.create_handler("09_app_server/mcp_e2e")
        p = (
            "Call ToolSearch for mcp__playwright__browser_navigate. Use mcp__playwright__browser_navigate "
            "to open http://127.0.0.1:45678/news. Then save its PNG exactly at /tmp/out/hacker-news.png. Finally reply."
        )
        c1 = h(_req([{"role": "user", "content": p}], tools=["ToolSearch"]))
        c2 = h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c1["tool"]["id"], "content": json.dumps({"type": "json", "value": {"activated_tools": ["mcp__playwright__browser_navigate"]}})}], tools=["ToolSearch"]))
        c3 = h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c2["tool"]["id"], "content": json.dumps({"type": "json", "value": {"activated_tools": ["mcp__playwright__browser_take_screenshot"]}})}], tools=["mcp__playwright__browser_navigate"]))
        nav_json = json.dumps({
            "type": "text",
            "text": "### Page\n- Page URL: http://127.0.0.1:45678/news\n- Page Title: Hacker News\n### Snapshot r1\n- [Snapshot](page-2026.yml)",
        })
        c4 = h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c3["tool"]["id"], "content": nav_json}], tools=["mcp__playwright__browser_take_screenshot"]))
        shot_json = json.dumps({"type": "text", "text": "### Result\n- [Screenshot of viewport](hacker-news.png)"})
        final = h(_req([{"role": "user", "content": p}, {"role": "tool", "tool_call_id": c4["tool"]["id"], "content": shot_json}]))
        self.assertEqual(final, {"text": "playwright-mcp-called"})
        self.assertEqual(v(), [])

    def test_user_action_http_and_desktop_cached_mode2_real_shapes(self):
        # HTTP interaction: real AskUserQuestion JSON + Bash allowOnce/deny/cancel envelopes.
        h, v = mock_handlers.create_handler("13_interaction/user_action_http")
        self.assertEqual(h(_req([{"role": "user", "content": "Reply with exactly INTERACTION_SESSION_READY"}])), {"text": "INTERACTION_SESSION_READY"})
        q_base = (
            "Call AskUserQuestion exactly once. Use header Execution Mode, question Choose mode, "
            "and exactly these options: id plan, label Plan, description Explore before execution; "
            "id direct, label Direct, description Execute immediately. After receiving the answer, respond with exactly "
        )
        q1 = h(_req([{"role": "user", "content": q_base + "QUESTION_OPTION_OK"}], tools=["AskUserQuestion"]))
        q1_res = json.dumps({"type": "json", "value": {"question": "Choose mode", "answer": {"type": "selectedOption", "optionId": "plan", "label": "Plan"}}})
        self.assertEqual(h(_req([{"role": "user", "content": q_base + "QUESTION_OPTION_OK"}, {"role": "tool", "tool_call_id": q1["tool"]["id"], "content": q1_res}], tools=["AskUserQuestion"])), {"text": "QUESTION_OPTION_OK"})

        q2 = h(_req([{"role": "user", "content": q_base + "QUESTION_OTHER_OK"}], tools=["AskUserQuestion"]))
        q2_res = json.dumps({"type": "json", "value": {"question": "Choose mode", "answer": {"type": "freeForm", "text": "Use a staged rollout"}}})
        self.assertEqual(h(_req([{"role": "user", "content": q_base + "QUESTION_OTHER_OK"}, {"role": "tool", "tool_call_id": q2["tool"]["id"], "content": q2_res}], tools=["AskUserQuestion"])), {"text": "QUESTION_OTHER_OK"})

        outcomes = [
            ("SANDBOX_ALLOW_ONCE_OK", _bash_ok()),
            ("SANDBOX_DENY_OK", _err("sandbox approval denied", "permission_rejection")),
            ("SANDBOX_CANCEL_UNUSED", None),
        ]
        for marker, result_json in outcomes:
            ap = f"Call Bash exactly once with this exact command: echo {marker}. Do not call any other tool. After the tool result, respond with exactly {marker}"
            ac = h(_req([{"role": "user", "content": ap}], tools=["Bash"]))
            if result_json is None:
                self.assertEqual(ac["tool"]["name"], "Bash")
                continue
            self.assertEqual(h(_req([{"role": "user", "content": ap}, {"role": "tool", "tool_call_id": ac["tool"]["id"], "content": result_json}], tools=["Bash"])), {"text": marker})
        report = ("Read report.txt first. Then Call Bash exactly once with this exact command: "
                  "echo done. Do not call any other tool. After the tool result, respond with exactly PRIVATE_REPORT_OK")
        messages = [{"role": "system", "content": "REPORT_REVIEW_POLICY_V1"}, {"role": "user", "content": report}]
        with TemporaryDirectory() as directory, patch.dict(os.environ, TALOS_E2E_TMP_ROOT=directory):
            (Path(directory) / "steer-admitted").touch()
            read = h(_req(messages, tools=["Read"]))["tool"]
        messages.extend([
            {"role": "tool", "tool_call_id": read["id"], "content": _file_read("report.txt", "PRIVATE_REPORT_17")},
            {"role": "user", "content": "Keep the report private."},
        ])
        search = h(_req(messages, tools=["ToolSearch"]))["tool"]
        messages.append({"role": "tool", "tool_call_id": search["id"], "content": "TodoWrite"})
        approval = h(_req(messages, tools=["Bash", "TodoWrite"]))["tool"]
        messages.append({"role": "assistant", "tool_calls": [{"id": approval["id"]}]})
        messages.append({"role": "tool", "tool_call_id": approval["id"], "content": _bash_ok()})
        self.assertEqual(h(_req(messages, tools=["Bash", "TodoWrite"])), {"text": "PRIVATE_REPORT_OK"})
        self.assertEqual(v(), [])

        # Desktop interaction: mode 1 returns real markers; modes 2 and 3 return cached unchanged marker
        # and tolerate symlinked paths (/tmp -> /private/tmp on macOS).
        dh, dv = mock_handlers.create_handler("13_interaction/user_action_desktop")
        self.assertEqual(dh(_req([{"role": "user", "content": "Reply with exactly DESKTOP_INTERACTION_READY"}])), {"text": "DESKTOP_INTERACTION_READY"})
        paths = ["/tmp/talos-desktop-mode-1.txt", "/tmp/talos-desktop-mode-2.txt", "/tmp/talos-desktop-mode-3.txt"]
        for mode_idx, mode in enumerate(("askForApproval", "approveForMe", "fullAccess"), start=1):
            mp = f"You must make exactly three independent Read tool calls, one for each exact path in this order: {', '.join(paths)}. Do not call any other tool. After all three tool results, respond with exactly DESKTOP_MODE_{mode}_OK"
            msgs = [{"role": "user", "content": mp}]
            for i, path in enumerate(paths, start=1):
                rc = dh(_req(msgs, tools=["Read"]))
                self.assertEqual(rc["tool"]["arguments"], {"path": path})
                resolved = str(Path(path).resolve())
                content = f"DESKTOP_MODE_CONTENT_{i}\n" if mode_idx == 1 else f"File unchanged since last read: {resolved}"
                msgs.append({"role": "tool", "tool_call_id": rc["tool"]["id"], "content": _file_read(resolved, content)})
            self.assertEqual(dh(_req(msgs, tools=["Read"])), {"text": f"DESKTOP_MODE_{mode}_OK"})
        self.assertTrue(dv())


class WebFixturesTests(unittest.TestCase):
    def test_web_fetch_mcp_and_web_search_fixtures(self):
        server, url, port = mock_web_fixtures.start_fixture("web_fetch")
        try:
            self.assertGreater(port, 0)
            st, body = _http_call(url)
            self.assertEqual(st, 200)
            self.assertIn(b"<title>Example Domain</title>", body)
        finally:
            server.shutdown()
            server.server_close()

        server, base, _port = mock_web_fixtures.start_fixture("web_search")
        try:
            # Firecrawl: rejects bad auth, rejects missing include_domains even with valid auth, accepts valid request.
            st, _ = _http_call(f"{base}/firecrawl/v2/search", data=b'{"query":"q","limit":3}', headers={"Content-Type": "application/json"})
            self.assertEqual(st, 401)
            st, _ = _http_call(
                f"{base}/firecrawl/v2/search",
                data=b'{"query":"firecrawl","limit":3}',
                headers={"Content-Type": "application/json", "Authorization": f"Bearer {mock_web_fixtures.MOCK_SEARCH_KEY}"},
            )
            self.assertEqual(st, 400)
            st, body = _http_call(
                f"{base}/firecrawl/v2/search",
                data=b'{"query":"firecrawl","limit":3,"include_domains":["firecrawl.dev"]}',
                headers={"Content-Type": "application/json", "Authorization": f"Bearer {mock_web_fixtures.MOCK_SEARCH_KEY}"},
            )
            self.assertEqual(st, 200)
            self.assertTrue(json.loads(body)["success"])

            # Tavily: rejects missing include_domains even with valid auth, accepts valid request.
            st, _ = _http_call(
                f"{base}/tavily/search",
                data=json.dumps({"api_key": mock_web_fixtures.MOCK_SEARCH_KEY, "query": "tavily", "max_results": 3}).encode(),
                headers={"Content-Type": "application/json"},
            )
            self.assertEqual(st, 400)
            st, body = _http_call(
                f"{base}/tavily/search",
                data=json.dumps({"api_key": mock_web_fixtures.MOCK_SEARCH_KEY, "query": "tavily", "max_results": 3, "include_domains": ["tavily.com"]}).encode(),
                headers={"Content-Type": "application/json"},
            )
            self.assertEqual(st, 200)
            self.assertTrue(json.loads(body)["results"])

            st, body = _http_call(f"{base}/brave/res/v1/web/search?q=brave&count=3", headers={"X-Subscription-Token": mock_web_fixtures.MOCK_SEARCH_KEY})
            self.assertEqual(st, 200)
            self.assertTrue(json.loads(body)["web"]["results"])
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    unittest.main()
