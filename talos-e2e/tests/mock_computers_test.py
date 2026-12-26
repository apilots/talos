"""Focused regression tests for groups 17/18 mock handlers, config isolation, and stateful contract auth."""

from __future__ import annotations

import json
import os
from pathlib import Path
import shlex
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch
import urllib.error
import urllib.request

import yaml

E2E = Path(__file__).resolve().parents[1]
REPO_ROOT = E2E.parent
SCRIPTS = E2E / "scripts"
for extra in (SCRIPTS, SCRIPTS / "multi_computer", SCRIPTS / "computer_workspace"):
    if str(extra) not in sys.path:
        sys.path.insert(0, str(extra))

import mock_computers
import mock_handlers
import runner

MIGRATED_17 = (
    "17_multi_computer/02_routing.sh",
    "17_multi_computer/03_reliability.sh",
    "17_multi_computer/04_collaboration.sh",
    "17_multi_computer/05_workspace.sh",
    "17_multi_computer/06_parity.sh",
)
MIGRATED_18_AUTH = (
    "18_computer_workspace/02_routing.sh",
    "18_computer_workspace/03_reliability.sh",
    "18_computer_workspace/04_collaboration.sh",
    "18_computer_workspace/05_parity.sh",
    "18_computer_workspace/06_workspace.sh",
    "18_computer_workspace/07_environment.sh",
    "18_computer_workspace/08_configuration.sh",
    "18_computer_workspace/09_plugins.sh",
    "18_computer_workspace/10_oauth.sh",
    "18_computer_workspace/11_product_ui.sh",
)
ALL_MIGRATED = MIGRATED_17 + MIGRATED_18_AUTH + ("18_computer_workspace/13_local_without_cloud.sh",)


def _req(
    messages: list[dict],
    *,
    stream: bool = True,
    tools: tuple[str, ...] = (),
    path: str = "/deepseek/chat/completions",
    model: str = "deepseek-flash",
) -> dict:
    body: dict = {"model": model, "stream": stream, "messages": messages}
    if tools:
        body["tools"] = [{"type": "function", "function": {"name": name}} for name in tools]
    return {"path": path, "body": body}


def _bash_json(stdout: str = "", *, status: str = "completed", exit_code: int = 0) -> str:
    return json.dumps({"type": "bash_output", "status": status, "exit_code": exit_code, "stdout": stdout})


def _http_json(url: str, body: dict | None = None, token: str | None = None) -> tuple[int, dict]:
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data_bytes = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data_bytes, headers=headers, method="POST" if body is not None else "GET")
    try:
        with urllib.request.urlopen(req, timeout=5) as resp:
            return resp.status, json.loads(resp.read())
    except urllib.error.HTTPError as err:
        return err.code, json.loads(err.read())


class RequirementsAndConfigIsolationTests(unittest.TestCase):
    def test_requirements_classification_auth_and_binaries(self):
        scenarios = E2E / "scenarios"
        for case in ALL_MIGRATED:
            req_mock = runner.requirements(scenarios, case, model_mode="mock")
            req_live = runner.requirements(scenarios, case, model_mode="live")
            self.assertEqual(runner.case_model_classification(req_mock), "mock", case)
            self.assertIn("mockllm", req_mock["binaries"], case)
            self.assertNotIn("mockllm", req_live["binaries"], case)
            self.assertTrue(mock_handlers.has_handler(case), case)

        for case in MIGRATED_17 + MIGRATED_18_AUTH:
            checks = runner.requirements(scenarios, case)["checks"]
            self.assertIn("multi_computer_auth", checks, case)
            self.assertNotIn("cloud", checks, case)

        for case in MIGRATED_18_AUTH:
            self.assertNotIn("app_server", runner.requirements(scenarios, case)["binaries"], case)

        reg = runner.requirements(scenarios, "18_computer_workspace/01_registration.sh", model_mode="mock")
        self.assertEqual(runner.case_model_classification(reg), "free")
        self.assertIn("cloud", reg["checks"])
        self.assertIn("app_server", reg["binaries"])

        local = runner.requirements(scenarios, "18_computer_workspace/13_local_without_cloud.sh")
        self.assertEqual(local["checks"], ["model"])

    def test_cluster_config_mock_isolation_and_live_preservation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg = yaml.safe_load((REPO_ROOT / "conf/talos-dev.yaml").read_text())
            cfg["llm"]["deepseek"]["base_url"] = "http://198.51.100.20:9999/v1"
            ext_cfg = root / "external.yaml"
            ext_cfg.write_text(yaml.safe_dump(cfg, sort_keys=False))
            ext_env = root / "external.env"
            ext_env.write_text("TALOS_LLM_DEEPSEEK_API_KEY=secret-key\n")

            base_env = {
                "TALOS_SCENARIO_REPORT_DIR": str(root / "report"),
                "TALOS_E2E_TMP_ROOT": str(root / "tmp"),
                "TALOS_TEST_CONFIG_TEMPLATE": str(ext_cfg),
                "TALOS_TEST_ENV_TEMPLATE": str(ext_env),
                "TALOS_LLM_DEEPSEEK_API_KEY": "secret-key",
                "NON_MODEL_CALLER_VAR": "keep-me",
            }
            with patch.dict(os.environ, base_env):
                os.environ.pop("TALOS_E2E_MODEL_MODE", None)
                os.environ.pop("TALOS_E2E_CASE_MODEL_MODE", None)
                os.environ.pop("TALOS_E2E_MOCK_LLM_URL", None)
                os.environ.pop("TALOS_E2E_CASE_EXECUTION_TYPE", None)
                import fixture

                with patch.object(fixture, "REPORT", root / "report"):
                    cluster = fixture.Cluster()
                    try:
                        # 1. Model mock mode: isolates template/.env/secrets and rewrites providers.
                        with patch.dict(
                            os.environ,
                            {"TALOS_E2E_CASE_MODEL_MODE": "mock", "TALOS_E2E_MOCK_LLM_URL": "http://127.0.0.1:44123"},
                        ):
                            mock_home = root / "mock-node"
                            env = cluster.config(mock_home, {}, port=18080, copy_env=True)
                            self.assertNotIn("TALOS_LLM_DEEPSEEK_API_KEY", env)
                            self.assertEqual(env["NON_MODEL_CALLER_VAR"], "keep-me")
                            self.assertEqual((mock_home / ".env").read_text(), "")
                            self.assertEqual((mock_home / ".env").stat().st_mode & 0o777, 0o600)
                            generated = yaml.safe_load((mock_home / "conf/talos.yaml").read_text())
                            self.assertEqual(generated["llm"]["deepseek"]["base_url"], "http://127.0.0.1:44123/deepseek")
                            self.assertEqual(generated["llm"]["deepseek"]["api_key"], "talos-e2e-mock-key")

                        # 2. Default free mode (no model URL): isolates secrets/template/.env without rewrite or error.
                        free_home = root / "free-node"
                        free_env = cluster.config(free_home, {}, port=18081, copy_env=True)
                        self.assertNotIn("TALOS_LLM_DEEPSEEK_API_KEY", free_env)
                        self.assertEqual(free_env["NON_MODEL_CALLER_VAR"], "keep-me")
                        self.assertEqual((free_home / ".env").read_text(), "")
                        free_cfg = yaml.safe_load((free_home / "conf/talos.yaml").read_text())
                        self.assertNotEqual(free_cfg["llm"]["deepseek"]["base_url"], "http://198.51.100.20:9999/v1")

                        # 3. Live fixture-only mode (no model URL): isolates secrets/template/.env without rewrite or error.
                        with patch.dict(
                            os.environ,
                            {"TALOS_E2E_MODEL_MODE": "live", "TALOS_E2E_CASE_EXECUTION_TYPE": "fixture-only"},
                        ):
                            fix_home = root / "fixture-only-node"
                            fix_env = cluster.config(fix_home, {}, port=18082, copy_env=True)
                            self.assertNotIn("TALOS_LLM_DEEPSEEK_API_KEY", fix_env)
                            self.assertEqual(fix_env["NON_MODEL_CALLER_VAR"], "keep-me")
                            self.assertEqual((fix_home / ".env").read_text(), "")
                            fix_cfg = yaml.safe_load((fix_home / "conf/talos.yaml").read_text())
                            self.assertNotEqual(fix_cfg["llm"]["deepseek"]["base_url"], "http://198.51.100.20:9999/v1")

                        # 4. Real live mode (TALOS_E2E_MODEL_MODE=live, TALOS_E2E_CASE_MODEL_MODE unset): preserves template and .env.
                        with patch.dict(os.environ, {"TALOS_E2E_MODEL_MODE": "live"}):
                            live_home = root / "live-node"
                            live_env = cluster.config(live_home, {}, port=18083, copy_env=True)
                            self.assertEqual(live_env["TALOS_LLM_DEEPSEEK_API_KEY"], "secret-key")
                            live_cfg = yaml.safe_load((live_home / "conf/talos.yaml").read_text())
                            self.assertEqual(live_cfg["llm"]["deepseek"]["base_url"], "http://198.51.100.20:9999/v1")
                            self.assertIn("TALOS_LLM_DEEPSEEK_API_KEY=secret-key", (live_home / ".env").read_text())
                    finally:
                        cluster.close()


class StatefulContractAuthDeviceLoginTests(unittest.TestCase):
    def test_device_login_poll_one_time_grant_cancel_and_logout_revocation(self):
        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(os.environ, {"TALOS_SCENARIO_REPORT_DIR": tmp, "TALOS_E2E_TMP_ROOT": tmp}):
                from deletion_auth_fixture import make_auth_server

                server = make_auth_server(0)
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                base = f"http://127.0.0.1:{server.server_port}"
                try:
                    status, started = _http_json(f"{base}/v1/auth/device/start", {})
                    self.assertEqual(status, 200)
                    sid, dcode, ucode = started["session_id"], started["device_code"], started["user_code"]
                    self.assertIn(f"session_id={sid}", started["verification_uri_complete"])
                    self.assertIn(f"user_code={ucode}", started["verification_uri_complete"])

                    # Visiting /device does not auto-approve; pending poll returns both status and interval_ms.
                    self.assertEqual(_http_json(f"{base}/device?session_id={sid}&user_code={ucode}")[1]["status"], "pending")
                    self.assertEqual(
                        _http_json(f"{base}/v1/auth/device/poll", {"session_id": sid, "device_code": dcode}),
                        (200, {"status": "pending", "interval_ms": 100}),
                    )

                    # Rejected approvals and wrong poll codes.
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/approve", {"session_id": sid, "user_code": ucode})[0], 401)
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/approve", {"session_id": sid, "user_code": "WRONG"}, token="e2e-alice")[0], 400)
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/approve", {"session_id": "missing", "user_code": ucode}, token="e2e-alice")[0], 404)
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/poll", {"session_id": sid, "device_code": "wrong-code"})[0], 400)

                    # Valid approval issues a distinct per-login token, consumed only once.
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/approve", {"session_id": sid, "user_code": ucode}, token="e2e-alice"), (200, {"status": "approved"}))
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/approve", {"session_id": sid, "user_code": ucode}, token="e2e-alice")[0], 409)

                    poll_status, polled = _http_json(f"{base}/v1/auth/device/poll", {"session_id": sid, "device_code": dcode})
                    self.assertEqual(poll_status, 200)
                    self.assertEqual(polled["status"], "approved")
                    issued = polled["auth"]["access_token"]
                    self.assertNotEqual(issued, "e2e-alice")
                    self.assertEqual(polled["auth"]["user"]["user_id"], "e2e-alice")
                    # Second poll returns expired and never re-issues a token.
                    self.assertEqual(
                        _http_json(f"{base}/v1/auth/device/poll", {"session_id": sid, "device_code": dcode}),
                        (200, {"status": "expired"}),
                    )
                    self.assertEqual(_http_json(f"{base}/v1/me", token=issued)[0], 200)
                    self.assertTrue(_http_json(f"{base}/v1/auth/introspect", {"token": issued})[1]["active"])

                    # Logout revokes only the issued token; bootstrap token stays active.
                    self.assertEqual(_http_json(f"{base}/v1/auth/logout", {}, token=issued), (200, {"success": True}))
                    self.assertFalse(_http_json(f"{base}/v1/auth/introspect", {"token": issued})[1]["active"])
                    self.assertEqual(_http_json(f"{base}/v1/me", token=issued)[0], 401)
                    self.assertTrue(_http_json(f"{base}/v1/auth/introspect", {"token": "e2e-alice"})[1]["active"])

                    # Cancel requires exact device_code and prevents subsequent approval/token issuance.
                    _, cstart = _http_json(f"{base}/v1/auth/device/start", {})
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/cancel", {"session_id": cstart["session_id"]})[0], 400)
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/cancel", {"session_id": cstart["session_id"], "device_code": "wrong"})[0], 400)
                    self.assertEqual(
                        _http_json(f"{base}/v1/auth/device/cancel", {"session_id": cstart["session_id"], "device_code": cstart["device_code"]}),
                        (200, {"status": "expired"}),
                    )
                    self.assertEqual(_http_json(f"{base}/v1/auth/device/approve", {"session_id": cstart["session_id"], "user_code": cstart["user_code"]}, token="e2e-alice")[0], 409)
                    self.assertEqual(
                        _http_json(f"{base}/v1/auth/device/poll", {"session_id": cstart["session_id"], "device_code": cstart["device_code"]}),
                        (200, {"status": "expired"}),
                    )
                finally:
                    server.shutdown()
                    server.server_close()
                    thread.join(timeout=3)


class HandlerBoundaryTests(unittest.TestCase):
    def test_zero_calls_fail_verification_for_all_16_cases(self):
        for case in ALL_MIGRATED:
            _, verify = mock_handlers.create_handler(case)
            self.assertTrue(verify(), f"{case} should fail verify() with zero calls")

    def test_tool_offer_duplicate_pending_and_failed_bash_boundaries(self):
        handler, _ = mock_handlers.create_handler("17_multi_computer/05_workspace")
        prompt = "Use Bash once to run: printf '%s' 'MARKER_A_abc123' > 'talos_a_iso_11223344.txt'. Then reply WROTE_A."
        with self.assertRaises(AssertionError):
            handler(_req([{"role": "user", "content": prompt}], tools=()))
        call = handler(_req([{"role": "user", "content": prompt}], tools=("Bash",)))
        # Duplicate pending submission for the same key is rejected.
        with self.assertRaises(AssertionError):
            handler(_req([{"role": "user", "content": prompt}], tools=("Bash",)))
        # Wrong tool_call_id or failed Bash JSON payload is rejected.
        with self.assertRaises(AssertionError):
            handler(_req([{"role": "user", "content": prompt}, {"role": "tool", "tool_call_id": "wrong", "content": _bash_json()}]))
        handler, _ = mock_handlers.create_handler("17_multi_computer/05_workspace")
        call = handler(_req([{"role": "user", "content": prompt}], tools=("Bash",)))
        with self.assertRaises(AssertionError):
            handler(_req([{"role": "user", "content": prompt}, {"role": "tool", "tool_call_id": call["tool"]["id"], "content": _bash_json("err", exit_code=1)}]))

        # 18/06 cat extracts clean stdout from bash_output JSON instead of returning raw JSON.
        ws_handler, _ = mock_handlers.create_handler("18_computer_workspace/06_workspace")
        rp = "Read result-a1b2c3d4.txt using Bash and reply with its content."
        rc = ws_handler(_req([{"role": "user", "content": rp}], tools=("Bash",)))
        self.assertEqual(
            ws_handler(_req([{"role": "user", "content": rp}, {"role": "tool", "tool_call_id": rc["tool"]["id"], "content": _bash_json("a1b2c3d4\n")}])),
            {"text": "a1b2c3d4"},
        )

        # 18/08 and 18/09 gate commands accept paths containing spaces (quoted safely) and reject mismatched suffixes.
        cfg_handler, _ = mock_handlers.create_handler("18_computer_workspace/08_configuration")
        spaced_cfg_path = "/tmp/my workspace/active-0123abcd"
        cfg_prompt = f"Use Bash once to run: touch {spaced_cfg_path}; sleep 25; echo CONFIG_GATE_OK. Then reply CONFIG_GATE_OK."
        cfg_call = cfg_handler(_req([{"role": "user", "content": cfg_prompt}], tools=("Bash",)))
        self.assertEqual(
            cfg_call["tool"]["arguments"]["command"],
            f"touch {shlex.quote(spaced_cfg_path)}; sleep 25; echo CONFIG_GATE_OK",
        )

        plg_handler, _ = mock_handlers.create_handler("18_computer_workspace/09_plugins")
        spaced_started = "/tmp/my temp dir/active-plugin-deadbeef"
        plg_cmd = (
            f"touch {shlex.quote(spaced_started)} && "
            f"for attempt in {{1..45}}; do if [ -f {shlex.quote(spaced_started + '.release')} ]; then "
            f"touch {shlex.quote(spaced_started + '.completed')} && echo PLUGIN_GATE_OK; exit $?; fi; sleep 1; done; exit 1"
        )
        plg_prompt = f"Use Bash once to run this exact command: `{plg_cmd}` Then reply with the command output."
        plg_call = plg_handler(_req([{"role": "user", "content": plg_prompt}], tools=("Bash",)))
        self.assertEqual(plg_call["tool"]["arguments"]["command"], plg_cmd)
        self.assertEqual(
            plg_handler(_req([{"role": "user", "content": plg_prompt}, {"role": "tool", "tool_call_id": plg_call["tool"]["id"], "content": _bash_json("PLUGIN_GATE_OK\n")}])),
            {"text": "PLUGIN_GATE_OK"},
        )
        bad_plg_cmd = plg_cmd.replace(".release", ".other")
        with self.assertRaises(AssertionError):
            plg_handler(_req([{"role": "user", "content": f"Use Bash once to run this exact command: `{bad_plg_cmd}` Then reply."}], tools=("Bash",)))

    def test_parity_compaction_and_configuration_compaction_boundaries(self):
        handler, verify = mock_handlers.create_handler("17_multi_computer/06_parity")
        for label in ("talos-a", "talos-b"):
            for idx in (1, 2):
                tok = f"PARITY_{idx}_{label}_a1b2c3"
                self.assertEqual(handler(_req([{"role": "user", "content": f"Reply with exact token {tok}."}])), {"text": tok})
            comp = handler(
                _req(
                    [
                        {"role": "system", "content": mock_computers.DREAM_MEMORY_MARKER},
                        {"role": "user", "content": "Mode: compaction\nTranscript..."},
                    ],
                    stream=False,
                )
            )
            self.assertEqual(json.loads(comp["text"]), {"mode": "compaction", "title": "Computer parity", "memory_candidates": []})
        self.assertEqual(verify(), [])

        cfg_handler, _ = mock_handlers.create_handler("18_computer_workspace/08_configuration")
        comp = cfg_handler(
            _req(
                [
                    {"role": "system", "content": mock_computers.DREAM_MEMORY_MARKER},
                    {"role": "user", "content": "Mode: compaction\nFound RELOAD_MEMORY_deadbeef in body"},
                ],
                stream=False,
            )
        )
        self.assertIn("RELOAD_MEMORY_deadbeef", json.loads(comp["text"])["facts"])
        recall_prompt = "What marker did you retrieve from Memory? Reply with only that marker."
        with self.assertRaises(AssertionError):
            cfg_handler(_req([{"role": "user", "content": recall_prompt}]))
        self.assertEqual(
            cfg_handler(_req([{"role": "system", "content": "Summary: RELOAD_MEMORY_deadbeef"}, {"role": "user", "content": recall_prompt}])),
            {"text": "RELOAD_MEMORY_deadbeef"},
        )

    def test_environment_mcp_and_reliability_boundaries(self):
        env_handler, _ = mock_handlers.create_handler("18_computer_workspace/07_environment")
        env_prompt = "Read the Computer document marker from your IDENTITY instructions and reply with just that marker."
        with self.assertRaises(AssertionError):
            env_handler(_req([{"role": "system", "content": "No marker"}, {"role": "user", "content": env_prompt}]))

        oauth_handler, _ = mock_handlers.create_handler("18_computer_workspace/10_oauth")
        op = "Call ToolSearch with exact query mcp__remote_oauth__inspect, then call that exact MCP tool. Reply REMOTE_OAUTH_TOOL_OK."
        ts = oauth_handler(_req([{"role": "user", "content": op}], tools=("ToolSearch",)))
        mc = oauth_handler(_req([{"role": "user", "content": op}, {"role": "tool", "tool_call_id": ts["tool"]["id"], "content": "ok"}], tools=("ToolSearch", "mcp__remote_oauth__inspect")))
        with self.assertRaises(AssertionError):
            oauth_handler(_req([{"role": "user", "content": op}, {"role": "tool", "tool_call_id": ts["tool"]["id"], "content": "ok"}, {"role": "tool", "tool_call_id": mc["tool"]["id"], "content": "unauthenticated"}]))

        # Reliability passes without raced interrupt hitting model, and rejects unexpected completion of NEVER_REACHED.
        rel_handler, rel_verify = mock_handlers.create_handler("17_multi_computer/03_reliability")
        for tok in ("RELIABLE_OK", "HEALTHY_A", "RESUMED_B"):
            self.assertEqual(rel_handler(_req([{"role": "user", "content": f"Reply {tok}."}])), {"text": tok})
        self.assertEqual(rel_verify(), [])
        sp = "Use Bash to run: sleep 30 && echo NEVER_REACHED. Then summarize."
        sc = rel_handler(_req([{"role": "user", "content": sp}], tools=("Bash",)))
        with self.assertRaises(AssertionError):
            rel_handler(_req([{"role": "user", "content": sp}, {"role": "tool", "tool_call_id": sc["tool"]["id"], "content": _bash_json("NEVER_REACHED")}]))


if __name__ == "__main__":
    unittest.main()
