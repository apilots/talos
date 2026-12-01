import io
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from harbor.models.model_api_format import ModelApiFormat
from harbor.utils.trajectory_validator import TrajectoryValidator

from arena_agent import VERSION, CustomAgent, download, installation_command, talos_connection
import payload

CATALOG = Path(__file__).resolve().parents[2] / "conf/talos.yaml"


def connection(model_id=None, api_format=ModelApiFormat.OPENAI_CHAT_COMPLETIONS):
    return SimpleNamespace(model_api_format=api_format, model_id=model_id,
                           execution_base_url=None, api_key="stub-$key")


class ConnectionTests(unittest.TestCase):
    def test_native_defaults_survive_missing_harbor_overrides(self):
        llm, credential = talos_connection(payload, CATALOG, connection(), "deepseek", None)
        self.assertEqual((llm["provider"], llm["model"]), ("deepseek", "deepseek-flash"))
        provider = llm["deepseek"]
        self.assertEqual(provider["base_url"], "https://api.deepseek.com")
        self.assertEqual(provider["models"][0]["reasoning_effort"], "high")
        self.assertEqual(credential, 'TALOS_LLM_DEEPSEEK_API_KEY="stub-\\$key"')
        self.assertNotIn("custom_providers", llm)

    def test_harbor_can_select_baseten_without_rewriting_catalog(self):
        before = CATALOG.read_bytes()
        with TemporaryDirectory() as directory:
            agent = CustomAgent(logs_dir=Path(directory), provider="baseten",
                                model_name="deepseek-ai/DeepSeek-V4.1-Flash-1017",
                                base_url="https://gateway.example/v1", reasoning_effort="max",
                                model_api_key_name="ARENA_KEY",
                                model_api_format="openai_chat_completions",
                                extra_env={"ARENA_KEY": "supplied-stub"})
            llm, credential = talos_connection(payload, CATALOG, agent.model_connection,
                                               agent.provider, agent.effort)
        self.assertEqual(llm["model"], "deepseek-ai/DeepSeek-V4.1-Flash-1017")
        self.assertEqual(credential, 'TALOS_LLM_CUSTOM_BASETEN_API_KEY="supplied-stub"')
        gateway = llm["custom_providers"]["baseten"]
        self.assertEqual(gateway["base_url"], "https://gateway.example/v1")
        self.assertEqual(gateway["models"][0]["reasoning_effort"], "max")
        self.assertEqual(gateway["models"][0]["reasoning_replay"], "reasoning_content")
        self.assertEqual(CATALOG.read_bytes(), before)

    def test_harbor_credential_defaults_follow_explicit_talos_provider(self):
        with TemporaryDirectory() as directory:
            agent = CustomAgent(logs_dir=Path(directory), provider="baseten",
                                model_name="zai-org/GLM-5.3",
                                extra_env={"DEEPSEEK_API_KEY": "deepseek-stub",
                                           "BASETEN_API_KEY": "baseten-stub"})
            llm, credential = talos_connection(payload, CATALOG, agent.model_connection,
                                               agent.provider, agent.effort)
        self.assertEqual(llm["model"], "zai-org/GLM-5.3")
        self.assertEqual(credential, 'TALOS_LLM_CUSTOM_BASETEN_API_KEY="baseten-stub"')

    def test_protocol_conflict_and_invalid_effort_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "requires Chat Completions"):
            talos_connection(payload, CATALOG, connection(api_format=ModelApiFormat.OPENAI_RESPONSES),
                             "deepseek", None)
        with self.assertRaisesRegex(ValueError, "does not support reasoning effort max"):
            talos_connection(payload, CATALOG, connection("meta-models/muse-spark-open"), "baseten", "max")

    def test_local_config_and_dotenv_preserve_defaults_except_supplied_overrides(self):
        with TemporaryDirectory() as directory:
            dotenv = Path(directory) / ".env"
            dotenv.write_text("TALOS_LLM_DEEPSEEK_API_KEY=fixture\n")
            with patch.dict("os.environ", TALOS_BENCH_REASONING_EFFORT="max",
                            TALOS_BENCH_BASE_URL="http://localhost:4011"):
                llm, credential = payload.resolve_model(Path(directory), None, None, CATALOG, dotenv)
            self.assertEqual((llm["provider"], llm["model"]), ("deepseek", "deepseek-flash"))
            self.assertEqual(llm["deepseek"]["base_url"], "http://localhost:4011")
            self.assertEqual(llm["deepseek"]["models"][0]["reasoning_effort"], "max")
            self.assertEqual(credential, "TALOS_LLM_DEEPSEEK_API_KEY=fixture")


class ArtifactTests(unittest.TestCase):
    def test_corrupt_download_is_rejected(self):
        with TemporaryDirectory() as directory, patch("arena_agent.urlopen", return_value=io.BytesIO(b"bad")):
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                download("https://example.invalid/product", Path(directory) / "product", "0" * 64, 100)

    def test_download_limit_is_enforced(self):
        with TemporaryDirectory() as directory, patch("arena_agent.urlopen", return_value=io.BytesIO(b"oversize")):
            with self.assertRaisesRegex(ValueError, "download limit"):
                download("https://example.invalid/product", Path(directory) / "product", "0" * 64, 1)


class InstallationTests(unittest.TestCase):
    def test_pinned_archive_installs_and_corruption_is_rejected(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / f"Talos-TUI-{VERSION}-linux-amd64.tar.gz"
            data = f"#!/bin/sh\necho 'talos {VERSION}'\n".encode()
            with tarfile.open(archive, "w:gz") as package:
                member = tarfile.TarInfo("bin/talos")
                member.size, member.mode = len(data), 0o755
                package.addfile(member, io.BytesIO(data))
            checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
            with patch("arena_agent.RELEASE_ROOT", root.as_uri()), patch(
                    "arena_agent.PRODUCTS", {"x86_64": ("amd64", checksum)}):
                result = subprocess.run(installation_command("x86_64", str(root / "installed")),
                                        shell=True, capture_output=True, text=True)
                self.assertEqual((result.returncode, result.stdout.strip()), (0, f"talos {VERSION}"))
                archive.write_bytes(b"corrupt archive")
                result = subprocess.run(installation_command("x86_64", str(root / "rejected")),
                                        shell=True, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("checksum mismatch", result.stderr)
                self.assertFalse((root / "rejected/bin/talos").exists())


class ExecutionTests(unittest.IsolatedAsyncioTestCase):
    async def test_failed_execution_preserves_shared_atif_and_original_exit(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            remote = root / "remote"
            remote.mkdir()
            (remote / "talos-run.json").write_text(json.dumps({
                "exit_code": 7, "model": "openai:test", "version": VERSION}))
            (remote / "talos-trajectory.json").write_text(json.dumps({
                "identity": {"sessionId": "session", "turnId": "turn"}}))
            (remote / "talos-transcript.json").write_text(json.dumps([
                {"startedAt": 1, "content": {"type": "userContent", "data": {"text": "task"}}},
                {"startedAt": 2, "content": {"type": "toolCall", "data": {
                    "callId": "call", "name": "shell", "arguments": {"value": {"command": "pwd"}}}}},
                {"startedAt": 3, "content": {"type": "toolResult", "data": {
                    "callId": "call", "content": "workspace", "isError": False}}},
            ]))
            native_logs = remote / "provider-logs"
            native_logs.mkdir()
            (native_logs / "talos.log").write_text(json.dumps({
                "target": "talos_llm_provider::protocol_provider",
                "timestamp": "2026-11-29T12:00:00Z",
                "fields": {
                    "event": "http_rejection", "protocol": "chat", "attempt": 1, "max_attempts": 1,
                    "elapsed_ms": 2, "http_status": 502, "will_retry": False,
                },
            }) + "\n")

            class Environment:
                async def exec(self, command):
                    return SimpleNamespace(return_code=7)

                async def download_dir(self, source, destination):
                    shutil.copytree(remote, destination, dirs_exist_ok=True)

            agent = CustomAgent(logs_dir=root / "logs", model_name="openai/test")
            agent.product = root / "product"
            agent.product.mkdir()
            for name in ("payload.py", "run_talos.py", "atif.py"):
                shutil.copyfile(Path(__file__).with_name(name), agent.product / name)
            from arena_agent import load_payload
            agent.payload = load_payload(agent.product)
            with patch.dict(sys.modules, {"run_talos": None}):
                with self.assertRaisesRegex(RuntimeError, "code 7"):
                    await agent.run("task", Environment(), SimpleNamespace())
            failures = json.loads((agent.logs_dir / "provider-http-failures.json").read_text())
            self.assertEqual([failure["http_status"] for failure in failures], [502])
            document = json.loads((agent.logs_dir / "trajectory.json").read_text())
            self.assertTrue(TrajectoryValidator().validate(document))
            self.assertEqual(document["extra"]["talos_exit_code"], 7)
            self.assertEqual(document["steps"][1]["observation"]["results"][0]["source_call_id"], "call")


if __name__ == "__main__":
    unittest.main()
