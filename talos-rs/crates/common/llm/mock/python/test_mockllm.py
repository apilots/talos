"""Unit tests for the stdlib `mockllm` Python helper."""

from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mockllm
from mockllm import MockLlmServer, resolve_mockllm_bin


def post_json(url: str, body: dict, headers: dict[str, str] | None = None) -> tuple[int, str, bytes]:
    req_headers = {"Content-Type": "application/json", **(headers or {})}
    req = urllib.request.Request(
        url,
        data=json.dumps(body).encode("utf-8"),
        headers=req_headers,
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return resp.status, resp.headers.get("Content-Type", ""), resp.read()
    except urllib.error.HTTPError as err:
        return err.code, err.headers.get("Content-Type", ""), err.read()


def make_fake_binary(directory: Path, script: str) -> Path:
    path = directory / "fake-mockllm"
    path.write_text("#!/usr/bin/env python3\n" + script, encoding="utf-8")
    path.chmod(0o755)
    return path


class MockLlmServerTest(unittest.TestCase):
    def test_chat_responses_and_messages_auto_rendering(self) -> None:
        observed = []

        def handler(req: dict) -> dict:
            observed.append((req["path"], req["headers"].get("x-test"), req["body"]["model"]))
            if req["path"].endswith("/chat/completions"):
                return {"text": "hello chat"}
            if req["path"].endswith("/responses"):
                return {"tool": {"id": "call_r1", "name": "Bash", "arguments": {"command": "echo hi"}}}
            if req["path"].endswith("/messages"):
                return {"text": "hello messages"}
            return {"status": 404, "json": {"error": "unexpected"}}

        with MockLlmServer(handler) as server:
            self.assertTrue(server.url.startswith("http://127.0.0.1:"))
            self.assertGreater(server.port, 0)

            status, ct, raw = post_json(
                f"{server.url}/p1/v1/chat/completions",
                {"model": "m-chat", "stream": False, "messages": [{"role": "user", "content": "hi"}]},
                {"X-Test": "lower-check"},
            )
            self.assertEqual(status, 200)
            self.assertIn("application/json", ct)
            self.assertEqual(json.loads(raw)["choices"][0]["message"]["content"], "hello chat")

            status, ct, raw = post_json(
                f"{server.url}/p2/v1/responses",
                {"model": "m-resp", "stream": True, "input": [{"role": "user", "content": "run"}]},
                {"X-Test": "resp-check"},
            )
            self.assertEqual(status, 200)
            self.assertIn("text/event-stream", ct)
            text = raw.decode("utf-8")
            self.assertIn("event: response.output_item.added", text)
            self.assertIn("call_r1", text)

            status, ct, raw = post_json(
                f"{server.url}/p3/v1/messages",
                {"model": "m-msg", "stream": True, "messages": [{"role": "user", "content": "hi"}]},
                {"X-Test": "msg-check"},
            )
            self.assertEqual(status, 200)
            self.assertIn("text/event-stream", ct)
            text = raw.decode("utf-8")
            self.assertIn("event: message_start", text)
            self.assertIn("hello messages", text)

        self.assertEqual(
            observed,
            [
                ("/p1/v1/chat/completions", "lower-check", "m-chat"),
                ("/p2/v1/responses", "resp-check", "m-resp"),
                ("/p3/v1/messages", "msg-check", "m-msg"),
            ],
        )

    def test_status_sse_and_raw_chunks(self) -> None:
        def handler(req: dict) -> dict:
            mode = req["body"]["mode"]
            if mode == "error":
                return {"status": 429, "json": {"error": {"message": "slow down"}}}
            if mode == "sse":
                return {"sse": [{"id": "c1", "choices": [{"index": 0, "delta": {"content": "ok"}, "finish_reason": "stop"}]}]}
            if mode == "chunks":
                return {
                    "content_type": "text/event-stream",
                    "chunks": [
                        {"delay_ms": 0, "data": ": heartbeat\n\n"},
                        {"delay_ms": 0, "data": "data: [DONE]\n\n"},
                    ],
                }
            raise AssertionError(f"unexpected mode: {mode}")

        with MockLlmServer(handler) as server:
            status, _, raw = post_json(f"{server.url}/v1/chat/completions", {"mode": "error"})
            self.assertEqual(status, 429)
            self.assertEqual(json.loads(raw)["error"]["message"], "slow down")

            status, ct, raw = post_json(f"{server.url}/v1/chat/completions", {"mode": "sse"})
            self.assertEqual(status, 200)
            self.assertIn("text/event-stream", ct)
            self.assertIn("data: [DONE]", raw.decode("utf-8"))

            status, ct, raw = post_json(f"{server.url}/v1/chat/completions", {"mode": "chunks"})
            self.assertEqual(status, 200)
            self.assertEqual(raw.decode("utf-8"), ": heartbeat\n\ndata: [DONE]\n\n")

    def test_callback_failure_returns_safe_http_summary_and_raises_original_on_exit(self) -> None:
        secret = "TOP_SECRET_AUTH_TOKEN_DO_NOT_LEAK"
        calls = 0

        def handler(req: dict) -> dict:
            nonlocal calls
            calls += 1
            if calls == 1:
                raise AssertionError(req["headers"].get("authorization"))
            if calls == 2:
                raise RuntimeError(f"boom {secret}")
            return {"text": "later retry succeeded"}

        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            with self.assertRaisesRegex(AssertionError, secret):
                with MockLlmServer(handler) as server:
                    status, _, raw = post_json(
                        f"{server.url}/v1/chat/completions",
                        {"model": "m", "stream": False, "messages": []},
                        {"Authorization": f"Bearer {secret}"},
                    )
                    self.assertEqual(status, 400)
                    self.assertNotIn(secret, raw.decode("utf-8"))
                    self.assertEqual(json.loads(raw)["error"]["message"], "fixture assertion failed")
                    status2, _, raw2 = post_json(
                        f"{server.url}/v1/chat/completions",
                        {"model": "m", "stream": False, "messages": []},
                        {"Authorization": f"Bearer {secret}"},
                    )
                    self.assertEqual(status2, 500)
                    self.assertNotIn(secret, raw2.decode("utf-8"))
                    self.assertEqual(json.loads(raw2)["error"]["message"], "mock handler failed")
                    # Even if a later retry succeeds, the first local failure still fails the test on exit.
                    status3, _, _ = post_json(
                        f"{server.url}/v1/chat/completions",
                        {"model": "m", "stream": False, "messages": []},
                    )
                    self.assertEqual(status3, 200)
        diagnostic = stderr.getvalue()
        self.assertIn("mockllm fixture assertion failed (test_mockllm.py:", diagnostic)
        self.assertNotIn(secret, diagnostic)

    def test_manual_close_preserves_primary_exception(self) -> None:
        server = MockLlmServer(lambda _req: (_ for _ in ()).throw(AssertionError("callback failure"))).start()
        with self.assertRaisesRegex(KeyError, "primary failure"):
            try:
                post_json(f"{server.url}/v1/chat/completions", {"model": "m", "stream": False, "messages": []})
                raise KeyError("primary failure")
            finally:
                server.close()

    def test_malformed_or_non_serializable_handler_reply_is_surfaced(self) -> None:
        for bad_reply in ("not-a-dict", {"bad": object()}):
            with self.subTest(bad_reply=type(bad_reply).__name__):
                with self.assertRaises(TypeError):
                    with MockLlmServer(lambda _req, r=bad_reply: r) as server:
                        status, _, raw = post_json(
                            f"{server.url}/v1/chat/completions",
                            {"model": "m", "stream": False, "messages": []},
                        )
                        self.assertEqual(status, 500)
                        self.assertEqual(json.loads(raw)["error"]["message"], "mock handler failed")

    def test_bad_url_and_startup_failure_clean_up_process(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bad_url = make_fake_binary(Path(td), 'print("not-a-url", flush=True)\nimport time; time.sleep(10)\n')
            with self.assertRaisesRegex(RuntimeError, "unexpected URL"):
                with MockLlmServer(lambda _req: {}, binary=bad_url):
                    pass

            wrong_host = make_fake_binary(Path(td), 'print("http://192.0.2.1:43210", flush=True)\n')
            with self.assertRaisesRegex(RuntimeError, "expected host"):
                with MockLlmServer(lambda _req: {}, binary=wrong_host):
                    pass

            wrong_port = make_fake_binary(Path(td), 'print("http://127.0.0.1:43210", flush=True)\n')
            with self.assertRaisesRegex(RuntimeError, "expected 43211"):
                with MockLlmServer(lambda _req: {}, port=43211, binary=wrong_port):
                    pass

            early_exit = make_fake_binary(Path(td), "import sys; sys.exit(7)\n")
            with self.assertRaisesRegex(RuntimeError, "exited"):
                with MockLlmServer(lambda _req: {}, binary=early_exit):
                    pass

    def test_unexpected_subprocess_exit_is_surfaced_without_race(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            immediate_crash = make_fake_binary(
                Path(td),
                'import sys\nprint("http://127.0.0.1:43210", flush=True)\nsys.exit(3)\n',
            )
            with self.assertRaisesRegex(RuntimeError, "status 3"):
                with MockLlmServer(lambda _req: {}, binary=immediate_crash):
                    pass

            eof_crash = make_fake_binary(
                Path(td),
                'import sys\nprint("http://127.0.0.1:43210", flush=True)\nsys.stdin.read()\nsys.exit(3)\n',
            )
            with self.assertRaisesRegex(RuntimeError, "status 3"):
                with MockLlmServer(lambda _req: {}, binary=eof_crash):
                    pass

    def test_port_and_bind_validation(self) -> None:
        for bad_port in (-1, 65536, True, "8080"):
            with self.subTest(bad_port=bad_port):
                with self.assertRaises(ValueError):
                    MockLlmServer(lambda _req: {}, port=bad_port)
        with self.assertRaises(ValueError):
            MockLlmServer(lambda _req: {}, bind="   ")

    def test_cargo_fallback_resolver_uses_talos_rs_and_target_dir(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td).resolve()
            talos_rs = root / "talos-rs"
            (talos_rs / "Cargo.toml").parent.mkdir(parents=True)
            (talos_rs / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
            fake_target = root / "custom-target"
            built = fake_target / "debug" / mockllm._exe_name()
            built.parent.mkdir(parents=True)
            built.write_text("bin", encoding="utf-8")
            built.chmod(0o755)
            fake_helper = talos_rs / "crates/common/llm/mock/python/mockllm.py"
            fake_helper.parent.mkdir(parents=True)
            fake_helper.write_text("", encoding="utf-8")

            env = {k: v for k, v in os.environ.items() if k != "TALOS_E2E_MOCKLLM_BIN"}
            env["CARGO_TARGET_DIR"] = str(fake_target)
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(mockllm, "__file__", str(fake_helper)), \
                 patch.object(mockllm.subprocess, "run") as run_mock:
                resolved = resolve_mockllm_bin()
            self.assertEqual(resolved, built)
            run_mock.assert_called_once_with(
                ["cargo", "build", "--locked", "-p", "talos-llm-mock", "--bin", "mockllm"],
                cwd=talos_rs,
                check=True,
            )

            rel_built = talos_rs / "rel-target/debug" / mockllm._exe_name()
            rel_built.parent.mkdir(parents=True)
            rel_built.write_text("bin", encoding="utf-8")
            rel_built.chmod(0o755)
            env["CARGO_TARGET_DIR"] = "rel-target"
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(mockllm, "__file__", str(fake_helper)), \
                 patch.object(mockllm.subprocess, "run"):
                self.assertEqual(resolve_mockllm_bin(), rel_built)

    def test_sibling_binary_resolution_works_in_isolated_temp_dir(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            directory = Path(td).resolve()
            fake_helper = directory / "mockllm.py"
            fake_helper.write_text("", encoding="utf-8")
            sibling = directory / mockllm._exe_name()
            sibling.write_text("bin", encoding="utf-8")
            sibling.chmod(0o755)
            env = {k: v for k, v in os.environ.items() if k != "TALOS_E2E_MOCKLLM_BIN"}
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(mockllm, "__file__", str(fake_helper)):
                self.assertEqual(resolve_mockllm_bin(), sibling)

    def test_linux_mockllm_bin_reuses_elf_and_falls_back_to_docker_for_macho(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "talos-bench/runtime").mkdir(parents=True)
            (root / "talos-bench/runtime/build.Dockerfile").write_text("FROM scratch\n", encoding="utf-8")
            elf = root / "elf-mockllm"
            elf.write_bytes(b"\x7fELFlinux")
            elf.chmod(0o755)
            with patch.dict(os.environ, {"TALOS_E2E_MOCKLLM_BIN": str(elf)}), \
                 patch.object(mockllm.subprocess, "run") as run_mock:
                with mockllm.linux_mockllm_bin(root) as resolved:
                    self.assertEqual(resolved, elf.resolve())
                run_mock.assert_not_called()

            macho = root / "macho-mockllm"
            macho.write_bytes(b"\xcf\xfa\xed\xfemacho")
            macho.chmod(0o755)

            def fake_buildx(cmd, **_kwargs):
                dest = next(a.split("dest=", 1)[1] for a in cmd if "dest=" in a)
                out = Path(dest) / "mockllm"
                out.write_bytes(b"\x7fELFbuilt")
                out.chmod(0o755)

            fake_helper = root / "isolated/mockllm.py"
            fake_helper.parent.mkdir(parents=True)
            fake_helper.write_text("", encoding="utf-8")

            with patch.dict(os.environ, {"TALOS_E2E_MOCKLLM_BIN": str(macho), "TALOS_BENCH_PLATFORM": "linux/arm64"}), \
                 patch.object(mockllm, "__file__", str(fake_helper)), \
                 patch.object(mockllm.subprocess, "check_output", return_value="linux/arm64\n"), \
                 patch.object(mockllm.subprocess, "run", side_effect=fake_buildx) as run_mock:
                with mockllm.linux_mockllm_bin(root) as resolved:
                    self.assertEqual(resolved.read_bytes(), b"\x7fELFbuilt")
                self.assertIn("--target", run_mock.call_args.args[0])
                self.assertIn("mockllm", run_mock.call_args.args[0])


if __name__ == "__main__":
    unittest.main()
