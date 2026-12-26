"""Focused regression tests for scoped mock config isolation and scenario mock handlers."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import yaml

E2E = Path(__file__).resolve().parents[1]
REPO_ROOT = E2E.parent
SCRIPTS = E2E / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import mock_common
import mock_config
import mock_handlers


class MockConfigIsolationAndHandlerTests(unittest.TestCase):
    def test_prepare_talos_home_isolates_only_mock_migrated_cases(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg = yaml.safe_load((REPO_ROOT / "conf/talos-dev.yaml").read_text())
            for provider in [*cfg["llm"].values(), *cfg["llm"]["custom_providers"].values()]:
                if isinstance(provider, dict) and "base_url" in provider:
                    provider["base_url"] = "http://198.51.100.10:9999/v1"
            ext_cfg = root / "external.yaml"
            ext_cfg.write_text(yaml.safe_dump(cfg, sort_keys=False))
            ext_env = root / "external.env"
            ext_env.write_text(
                "TALOS_LLM_BASE_URL=http://198.51.100.10:9999/v1\n"
                "TALOS_LLM_DEEPSEEK_API_KEY=secret-should-not-leak\n"
                "TALOS_CONFIG=/should/not/persist\n"
                "UNRELATED_VAR=keep-me\n"
            )

            mock_home = root / "mock-home"
            env = {
                **os.environ,
                "TALOS_HOME": str(mock_home),
                "TALOS_CONFIG": str(ext_cfg),
                "TALOS_TEST_CONFIG_TEMPLATE": str(ext_cfg),
                "TALOS_TEST_ENV_TEMPLATE": str(ext_env),
                "TALOS_LLM_BASE_URL": "http://198.51.100.10:9999/v1",
                "TALOS_LLM_DEEPSEEK_API_KEY": "secret-should-not-leak",
                "TALOS_E2E_CASE_MODEL_MODE": "mock",
                "TALOS_E2E_MOCK_LLM_URL": "http://127.0.0.1:43210",
            }
            res = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'source "{SCRIPTS / "common.sh"}"; prepare_talos_home; '
                    'printf "CFG=%s|BASE=%s|KEY=%s\\n" "${TALOS_CONFIG:-}" "${TALOS_LLM_BASE_URL:-}" "${TALOS_LLM_DEEPSEEK_API_KEY:-}"',
                ],
                env=env,
                text=True,
                capture_output=True,
                check=True,
            )
            self.assertEqual(res.stdout.strip(), "CFG=|BASE=|KEY=")
            env_text = (mock_home / ".env").read_text()
            self.assertIn("UNRELATED_VAR=keep-me", env_text)
            self.assertNotIn("TALOS_LLM_", env_text)
            self.assertNotIn("TALOS_CONFIG", env_text)

            generated = yaml.safe_load((mock_home / "conf/talos.yaml").read_text())
            for name, provider in generated["llm"].items():
                if name == "custom_providers":
                    for custom_name, custom in provider.items():
                        self.assertEqual(custom["base_url"], f"http://127.0.0.1:43210/custom/{custom_name}")
                        self.assertEqual(custom["api_key"], "talos-e2e-mock-key")
                elif isinstance(provider, dict) and "base_url" in provider:
                    self.assertEqual(provider["base_url"], f"http://127.0.0.1:43210/{name}")
                    if name != "ollama":
                        self.assertEqual(provider["api_key"], "talos-e2e-mock-key")

            # Free case (TALOS_E2E_CASE_MODEL_MODE unset): preserves template base_url untouched.
            free_home = root / "free-home"
            free_env = {
                k: v for k, v in env.items() if k not in ("TALOS_E2E_CASE_MODEL_MODE", "TALOS_E2E_MOCK_LLM_URL")
            }
            free_env["TALOS_HOME"] = str(free_home)
            subprocess.run(
                ["bash", "-c", f'source "{SCRIPTS / "common.sh"}"; prepare_talos_home'],
                env=free_env,
                text=True,
                capture_output=True,
                check=True,
            )
            free_cfg = yaml.safe_load((free_home / "conf/talos.yaml").read_text())
            self.assertEqual(free_cfg["llm"]["deepseek"]["base_url"], "http://198.51.100.10:9999/v1")

    def test_chat_handler_separates_auxiliary_calls_and_sanitizes_errors(self):
        handler, verify = mock_handlers.create_handler("05_cli/full_flow")
        self.assertTrue(verify())

        title_reply = handler(
            {
                "path": "/deepseek/chat/completions",
                "body": {
                    "model": "deepseek-flash",
                    "stream": False,
                    "messages": [
                        {"role": "system", "content": "Generate a concise session title for the conversation."},
                        {"role": "user", "content": '{"user_message":"hello from cli scenario"}'},
                    ],
                },
            }
        )
        self.assertEqual(title_reply, {"text": "Mock E2E Session"})
        self.assertTrue(verify())

        # Unexpected prompt raises sanitized error without echoing raw user content.
        with self.assertRaises(AssertionError) as ctx:
            handler(
                {
                    "path": "/deepseek/chat/completions",
                    "body": {
                        "model": "deepseek-flash",
                        "stream": True,
                        "messages": [{"role": "user", "content": "PRIVATE_USER_SECRET_TEXT"}],
                    },
                }
            )
        self.assertNotIn("PRIVATE_USER_SECRET_TEXT", str(ctx.exception))

        turn_reply = handler(
            {
                "path": "/deepseek/chat/completions",
                "body": {
                    "model": "deepseek-flash",
                    "stream": True,
                    "messages": [{"role": "user", "content": "hello from cli scenario"}],
                },
            }
        )
        self.assertEqual(turn_reply, {"text": "MOCK_CLI_FULL_FLOW_PRIMARY_REPLY_OK"})
        self.assertEqual(verify(), [])

    def test_shared_bash_handler_requires_tool_offer_and_matching_result(self):
        handler, verify = mock_handlers.create_handler("06_tools/cli_bash")
        # Rejects when Bash tool is not offered.
        with self.assertRaises(AssertionError):
            handler(
                {
                    "path": "/deepseek/chat/completions",
                    "body": {
                        "model": "deepseek-flash",
                        "stream": True,
                        "tools": [],
                        "messages": [{"role": "user", "content": "Call Bash with ls"}],
                    },
                }
            )

        # Round 1: emits Bash tool call.
        call_reply = handler(
            {
                "path": "/deepseek/chat/completions",
                "body": {
                    "model": "deepseek-flash",
                    "stream": True,
                    "tools": [{"type": "function", "function": {"name": "Bash"}}],
                    "messages": [{"role": "user", "content": "Call Bash with ls"}],
                },
            }
        )
        self.assertEqual(call_reply["tool"]["name"], "Bash")
        call_id = call_reply["tool"]["id"]
        self.assertTrue(verify())

        # Round 2: rejects mismatched tool_call_id.
        with self.assertRaises(AssertionError):
            handler(
                {
                    "path": "/deepseek/chat/completions",
                    "body": {
                        "model": "deepseek-flash",
                        "stream": True,
                        "messages": [
                            {"role": "user", "content": "Call Bash with ls"},
                            {"role": "tool", "tool_call_id": "wrong_id", "content": "file.txt"},
                        ],
                    },
                }
            )

        # Round 2: echoes actual tool result without fabricating output.
        final_reply = handler(
            {
                "path": "/deepseek/chat/completions",
                "body": {
                    "model": "deepseek-flash",
                    "stream": True,
                    "messages": [
                        {"role": "user", "content": "Call Bash with ls"},
                        {"role": "tool", "tool_call_id": call_id, "content": "actual_dir_entry.txt"},
                    ],
                },
            }
        )
        self.assertEqual(final_reply, {"text": "<tool_output>actual_dir_entry.txt</tool_output>"})
        self.assertEqual(verify(), [])

    def test_mock_config_apply_in_place_and_rejects_invalid_routes(self):
        cfg = yaml.safe_load((REPO_ROOT / "conf/talos-dev.yaml").read_text())
        original_url = cfg["llm"]["deepseek"]["base_url"]
        with patch.dict(os.environ, {"TALOS_E2E_CASE_MODEL_MODE": ""}, clear=False):
            mock_config.apply_mock_config(cfg)
        self.assertEqual(cfg["llm"]["deepseek"]["base_url"], original_url)

        with patch.dict(
            os.environ,
            {"TALOS_E2E_CASE_MODEL_MODE": "mock", "TALOS_E2E_MOCK_LLM_URL": "http://127.0.0.1:41234"},
            clear=False,
        ):
            mock_config.apply_mock_config(cfg)
        self.assertEqual(cfg["llm"]["deepseek"]["base_url"], "http://127.0.0.1:41234/deepseek")
        for custom_name, custom_cfg in cfg["llm"]["custom_providers"].items():
            self.assertEqual(custom_cfg["base_url"], f"http://127.0.0.1:41234/custom/{custom_name}")

        bad_route = {
            "llm": {"provider": "unknown_provider", "deepseek": {"base_url": "https://api.deepseek.com"}},
            "agent": {"inner_model": {"provider": "deepseek", "id": "deepseek-flash"}},
        }
        with patch.dict(
            os.environ,
            {"TALOS_E2E_CASE_MODEL_MODE": "mock", "TALOS_E2E_MOCK_LLM_URL": "http://127.0.0.1:41234"},
            clear=False,
        ):
            with self.assertRaises(SystemExit):
                mock_config.apply_mock_config(bad_route)

        with patch.dict(
            os.environ,
            {"TALOS_E2E_CASE_MODEL_MODE": "mock", "TALOS_E2E_MOCK_LLM_URL": "https://example.com:443"},
            clear=False,
        ):
            with self.assertRaises(SystemExit):
                mock_config.apply_mock_config(cfg)

    def test_mock_common_tail_and_match_tool_result_helpers(self):
        no_user_body = {
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "tool", "tool_call_id": "pre_user_call", "content": "ignored"},
            ]
        }
        self.assertEqual(mock_common._tail_tool_results(no_user_body), ("", []))
        body = {
            "messages": [
                {"role": "tool", "tool_call_id": "before_first_user", "content": "ignored"},
                {"role": "user", "content": "turn 1 prompt"},
                {"role": "tool", "tool_call_id": "old_call", "content": "stale output"},
                {"role": "user", "content": [{"type": "text", "text": "turn 2 prompt"}]},
                {"role": "tool", "tool_call_id": "call_2", "content": "fresh output"},
                {"role": "tool", "tool_call_id": "call_empty", "content": "   "},
            ]
        }
        user_text, results = mock_common._tail_tool_results(body)
        self.assertEqual(user_text, "turn 2 prompt")
        self.assertEqual([r["tool_call_id"] for r in results], ["call_2", "call_empty"])
        self.assertEqual(mock_common._match_tool_result("case_x", results, "call_2"), "fresh output")
        with self.assertRaises(AssertionError):
            mock_common._match_tool_result("case_x", results, "old_call")
        with self.assertRaises(AssertionError):
            mock_common._match_tool_result("case_x", results, "call_empty")
        with self.assertRaises(AssertionError):
            mock_common._match_tool_result("case_x", results, "")


if __name__ == "__main__":
    unittest.main()
