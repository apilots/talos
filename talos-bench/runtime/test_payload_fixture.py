"""Regression tests for staging the standalone benchmark mock fixture."""

import asyncio
import importlib.util
import os
from pathlib import Path
import shutil
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import payload


class FakeEnvironment:
    def __init__(self, *, chmod_code=0):
        self.uploads = []
        self.execs = []
        self.chmod_code = chmod_code

    async def upload_file(self, source, destination):
        self.uploads.append((Path(source), destination))

    async def exec(self, command, *, user=None):
        self.execs.append((command, user))
        return SimpleNamespace(return_code=self.chmod_code)


class UploadFixtureTests(unittest.TestCase):
    def test_upload_fixture_stages_helper_binary_and_fixture_with_root_chmod(self):
        with tempfile.TemporaryDirectory() as td:
            fake_bin = Path(td) / "mockllm"
            fake_bin.write_bytes(b"\x7fELFbinary")
            fake_bin.chmod(0o755)
            env = FakeEnvironment()
            with patch.dict(os.environ, {"TALOS_E2E_MOCKLLM_BIN": str(fake_bin)}):
                asyncio.run(payload.upload_fixture(env, "/tmp"))

        destinations = [dest for _, dest in env.uploads]
        self.assertEqual(destinations, ["/tmp/mockllm.py", "/tmp/mockllm", "/tmp/fixture.py"])
        self.assertEqual(env.uploads[1][0], fake_bin.resolve())
        self.assertEqual(env.execs, [("chmod 755 /tmp/mockllm", "root")])

    def test_upload_fixture_fails_when_chmod_fails(self):
        with tempfile.TemporaryDirectory() as td:
            fake_bin = Path(td) / "mockllm"
            fake_bin.write_bytes(b"\x7fELFbinary")
            fake_bin.chmod(0o755)
            env = FakeEnvironment(chmod_code=1)
            with patch.dict(os.environ, {"TALOS_E2E_MOCKLLM_BIN": str(fake_bin)}):
                with self.assertRaisesRegex(RuntimeError, "Could not mark /tmp/mockllm executable"):
                    asyncio.run(payload.upload_fixture(env, "/tmp"))

    def test_staged_standalone_adapter_reuses_sibling_elf_without_repo_or_docker(self):
        repo_root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as td:
            adapter = Path(td) / "adapter"
            adapter.mkdir()
            shutil.copy2(Path(__file__).with_name("payload.py"), adapter / "payload.py")
            shutil.copy2(Path(__file__).with_name("fixture.py"), adapter / "fixture.py")
            shutil.copy2(repo_root / "talos-rs/crates/common/llm/mock/python/mockllm.py", adapter / "mockllm.py")
            sibling_bin = adapter / "mockllm"
            sibling_bin.write_bytes(b"\x7fELFstaged")
            sibling_bin.chmod(0o755)

            spec = importlib.util.spec_from_file_location("staged_payload", adapter / "payload.py")
            staged_payload = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(staged_payload)

            env = FakeEnvironment()
            clean_env = {k: v for k, v in os.environ.items() if k != "TALOS_E2E_MOCKLLM_BIN"}
            with patch.dict(os.environ, clean_env, clear=True):
                asyncio.run(staged_payload.upload_fixture(env, "/installed-agent/talos"))

        self.assertEqual([d for _, d in env.uploads], [
            "/installed-agent/talos/mockllm.py",
            "/installed-agent/talos/mockllm",
            "/installed-agent/talos/fixture.py",
        ])
        self.assertEqual(env.uploads[1][0], sibling_bin.resolve())
        self.assertEqual(env.execs, [("chmod 755 /installed-agent/talos/mockllm", "root")])


if __name__ == "__main__":
    unittest.main()
