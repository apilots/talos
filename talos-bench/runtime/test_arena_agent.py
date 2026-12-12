import io
import json
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
import yaml
from unittest.mock import patch

from harbor.models.model_api_format import ModelApiFormat
from harbor.utils.trajectory_validator import TrajectoryValidator

from arena_agent import VERSION, CustomAgent, download, talos_environment, benchmark_configuration
import payload

CATALOG = Path(__file__).resolve().parents[2] / "conf/talos.yaml"


class BenchmarkConfigTests(unittest.TestCase):
    def test_arena_profile_defaults_match_arena_rules(self):
        profile = Path(__file__).resolve().parents[2] / "conf/talos-bench.yaml"
        config = yaml.safe_load(profile.read_text())
        self.assertFalse(config["worker"]["memory"]["reflection_enabled"])
        self.assertEqual(config["worker"]["agent"]["kernel"]["output"],
                         {"max_tokens": 131072, "upper_limit": 131072})
        self.assertEqual((config["worker"]["llm"]["provider"], config["worker"]["llm"]["model"]),
                         ("deepseek", "deepseek-flash"))
        model = next(item for item in config["worker"]["llm"]["deepseek"]["models"]
                     if item["id"] == "deepseek-flash")
        self.assertEqual(model["reasoning_effort"], "max")

        # Current and pinned released products keep their own native schema.
        for installed in [
            {"agent": {"kernel": {}}, "gateway": {}, "cloud": {}, "logging": {}, "native_marker": 1},
            {"worker": {"agent": {"kernel": {}}}, "server": {}, "common": {}, "logging": {}, "native_marker": 1},
        ]:
            actual = benchmark_configuration(installed, config)
            owned = "worker" in installed
            execution = actual["worker"] if owned else actual
            self.assertEqual(actual["native_marker"], 1)
            self.assertEqual(execution["agent"]["kernel"]["output"], config["worker"]["agent"]["kernel"]["output"])
            self.assertEqual(execution["llm"]["model"], "deepseek-flash")
            self.assertFalse(execution["memory"]["reflection_enabled"])
            self.assertFalse(actual["logging"]["upstream_request_id"])
            self.assertNotIn("llm", actual if owned else actual.get("worker", {}))
            self.assertEqual("common" in actual, owned)
            self.assertEqual("http_retry" in execution["llm"]["deepseek"], owned)


class ConnectionTests(unittest.TestCase):
    def test_native_defaults_are_left_to_talos(self):
        with TemporaryDirectory() as directory, patch.dict("os.environ", clear=True):
            agent = CustomAgent(logs_dir=Path(directory))
            self.assertEqual(talos_environment(agent.model_connection, agent.effort),
                             {"TALOS_LLM_PROVIDER": "deepseek"})

    def test_harbor_overrides_map_to_product_environment(self):
        with TemporaryDirectory() as directory:
            agent = CustomAgent(logs_dir=Path(directory), provider="baseten",
                                model_name="deepseek-ai/DeepSeek-V4.1-Flash-1017",
                                base_url="https://gateway.example/v1", reasoning_effort="low",
                                model_api_key_name="ARENA_KEY",
                                model_api_format="openai_chat_completions",
                                extra_env={"ARENA_KEY": "supplied-stub"})
            env = talos_environment(agent.model_connection, agent.effort)
        self.assertEqual(env, {
            "TALOS_LLM_PROVIDER": "baseten",
            "TALOS_LLM_MODEL": "deepseek-ai/DeepSeek-V4.1-Flash-1017",
            "TALOS_LLM_BASE_URL": "https://gateway.example/v1",
            "TALOS_LLM_REASONING_EFFORT": "light",
        })

    def test_harbor_credential_defaults_follow_explicit_talos_provider(self):
        with TemporaryDirectory() as directory:
            agent = CustomAgent(logs_dir=Path(directory), provider="baseten",
                                model_name="zai-org/GLM-5.3",
                                extra_env={"DEEPSEEK_API_KEY": "deepseek-stub",
                                           "BASETEN_API_KEY": "baseten-stub"})
            self.assertEqual(agent.model_connection.api_key, "baseten-stub")

    def test_model_namespaces_are_preserved_by_the_talos_provider(self):
        models = (
            (None, "deepseek/deepseek-flash", "deepseek-flash"),
            ("baseten", "deepseek-ai/DeepSeek-V4.1-Flash-1017", "deepseek-ai/DeepSeek-V4.1-Flash-1017"),
            ("baseten", "zai-org/GLM-5.3", "zai-org/GLM-5.3"),
            ("baseten", "moonshotai/Kimi-K3", "moonshotai/Kimi-K3"),
            ("baseten", "meta-models/muse-spark-open", "meta-models/muse-spark-open"),
        )
        with TemporaryDirectory() as directory:
            for provider, model, expected in models:
                with self.subTest(model=model):
                    agent = CustomAgent(logs_dir=Path(directory), model_name=model, provider=provider)
                    self.assertEqual(agent.model_connection.model_id, expected)

    def test_model_provider_cannot_disagree_with_the_talos_provider(self):
        cases = (
            (None, "baseten/deepseek-flash"),
            (None, "openai/deepseek-flash"),
            ("baseten", "deepseek/zai-org/GLM-5.3"),
        )
        with TemporaryDirectory() as directory:
            for provider, model in cases:
                with self.subTest(provider=provider, model=model):
                    with self.assertRaisesRegex(ValueError, "conflicts with the selected Talos provider"):
                        agent = CustomAgent(logs_dir=Path(directory), model_name=model, provider=provider,
                                            extra_env={"DEEPSEEK_API_KEY": "deepseek-stub",
                                                       "BASETEN_API_KEY": "baseten-stub",
                                                       "OPENAI_API_KEY": "openai-stub"})
                        self.assertIsNotNone(agent.model_connection)

    def test_protocol_conflict_is_rejected(self):
        with TemporaryDirectory() as directory:
            with self.assertRaisesRegex(ValueError, "Unsupported API format"):
                agent = CustomAgent(logs_dir=Path(directory), model_api_format=ModelApiFormat.OPENAI_RESPONSES)
                self.assertIsNotNone(agent.model_connection)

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


class ExecutionTests(unittest.IsolatedAsyncioTestCase):
    async def test_setup_requires_a_release_with_native_model_overrides_and_a_key(self):
        with TemporaryDirectory() as directory:
            agent = CustomAgent(logs_dir=Path(directory), model_name="deepseek-flash")
            with patch("arena_agent.VERSION", "0.1.19"):
                with self.assertRaisesRegex(RuntimeError, "native model environment overrides"):
                    await agent.setup(object())
            with patch("arena_agent.VERSION", "0.1.20"), patch.dict("os.environ", clear=True):
                with self.assertRaisesRegex(ValueError, "needs an API credential"):
                    await agent.setup(object())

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
                async def exec(self, command, *, env):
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
            agent.talos_env = {"TALOS_LLM_PROVIDER": "deepseek"}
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
