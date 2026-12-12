"""Exercise the fixed-release Arena adapter through Harbor and a controlled model."""

import argparse
import asyncio
from contextlib import nullcontext
from hashlib import file_digest, sha256
import json
from pathlib import Path
import shutil
import tarfile
from tempfile import TemporaryDirectory
import tomllib
from unittest.mock import patch
import uuid

from harbor.environments.docker.docker import DockerEnvironment
from harbor.models.agent.context import AgentContext
from harbor.models.task.config import EnvironmentConfig
from harbor.models.trial.paths import TrialPaths
from harbor.utils.trajectory_validator import TrajectoryValidator

import arena_agent

ROOT = Path(__file__).resolve().parents[2]
SMOKE_DOCKERFILE = ROOT / "talos-e2e/docker/tui-install-debian-12.Dockerfile"
BASETEN_REPLAY_FIELDS = {
    "zai-org/GLM-5.3": "reasoning",
    "deepseek-ai/DeepSeek-V4.1-Flash-1017": "reasoning_content",
}
TOOL_REASONING = ("Fixture reasoning before tool.", " ", "\n")
MODEL_SERVER = '''from pathlib import Path
import json
import signal
from fixture import model_config, tool_responses

def respond(request):
    if NATIVE:
        assert request.get("thinking") == {"type": "enabled"}
    assert request.get("max_tokens") == 131072, "Benchmark output limit did not reach the provider"
    assert request.get("reasoning_effort") == EFFORT, "Reasoning effort did not reach the provider"
    if results := tool_responses(request):
        assert "ARENA_SMOKE_TOOL_OK" in results[-1]["content"]
        if REPLAY_FIELD:
            assistant = request["messages"][request["messages"].index(results[-1]) - 1]
            assert assistant["role"] == "assistant"
            assert assistant["tool_calls"][0]["id"] == results[-1]["tool_call_id"]
            assert assistant.get(REPLAY_FIELD) == "".join(TOOL_REASONING), assistant
            other_field = "reasoning" if REPLAY_FIELD == "reasoning_content" else "reasoning_content"
            assert other_field not in assistant, assistant
            print(json.dumps({
                "sse_reasoning_content": TOOL_REASONING,
                "assistant_replay": {REPLAY_FIELD: assistant[REPLAY_FIELD]},
                "tool_call_id": results[-1]["tool_call_id"],
            }), flush=True)
        return "ARENA_SMOKE_DONE"
    return "Bash", {"command": "printf ARENA_SMOKE_TOOL_OK > /tmp/arena-smoke-result && cat /tmp/arena-smoke-result"}

with model_config(MODEL_ID, respond, tool_reasoning_chunks=TOOL_REASONING) as model:
    Path("/tmp/arena-smoke-endpoint").write_text(model["custom_providers"]["fixture"]["base_url"])
    signal.pause()
'''


async def smoke(output, provider=None, product=None, baseten_model="zai-org/GLM-5.3",
                dockerfile=SMOKE_DOCKERFILE):
    model_id = baseten_model if provider == "baseten" else "deepseek-flash"
    replay_field = BASETEN_REPLAY_FIELDS[model_id] if provider == "baseten" else None
    reasoning_chunks = TOOL_REASONING if replay_field else ()
    output.mkdir(parents=True)
    paths = TrialPaths(output / "trial")
    paths.mkdir()
    with TemporaryDirectory(prefix="arena-smoke-") as temporary:
        directory = Path(temporary)
        shutil.copyfile(dockerfile, directory / "Dockerfile")
        server = directory / "model_server.py"
        effort = "max"
        server.write_text(
            f"MODEL_ID = {model_id!r}\nNATIVE = {provider is None!r}\nEFFORT = {effort!r}\n"
            f"REPLAY_FIELD = {replay_field!r}\nTOOL_REASONING = {reasoning_chunks!r}\n" + MODEL_SERVER)
        environment = DockerEnvironment(
            environment_dir=directory, environment_name="talos-arena-smoke",
            session_id=uuid.uuid4().hex, trial_paths=paths,
            task_env_config=EnvironmentConfig(workdir="/workspace"))
        try:
            async with asyncio.timeout(360):
                await environment.start(force_build=False)
                await environment.upload_file(Path(__file__).with_name("fixture.py"), "/tmp/fixture.py")
                await environment.upload_file(server, "/tmp/model_server.py")
                result = await environment.exec(
                    "python3 /tmp/model_server.py >/tmp/arena-model.log 2>&1 </dev/null & "
                    "timeout 15 sh -c 'until test -s /tmp/arena-smoke-endpoint; do sleep 0.1; done; "
                    "cat /tmp/arena-smoke-endpoint'")
                if result.return_code:
                    raise RuntimeError("Controlled model did not become ready")
                agent = arena_agent.CustomAgent(
                    logs_dir=paths.agent_dir, model_name=model_id if provider else None,
                    provider=provider, reasoning_effort=effort if provider else None,
                    base_url=result.stdout.strip(), model_api_format="openai_chat_completions",
                    model_api_key_name="ARENA_FIXTURE_KEY", extra_env={"ARENA_FIXTURE_KEY": "fixture"})
                context = AgentContext()
                release = {}
                expected_digest = None
                if product:
                    result = await environment.exec("uname -m")
                    architecture = {"aarch64": "arm64", "x86_64": "amd64"}[result.stdout.strip()]
                    with (ROOT / "talos-rs/Cargo.toml").open("rb") as manifest:
                        version = tomllib.load(manifest)["workspace"]["package"]["version"]
                    archive = directory / f"Talos-TUI-{version}-linux-{architecture}.tar.gz"
                    with tarfile.open(archive, "w:gz") as package:
                        package.add(product, arcname=".")
                    with archive.open("rb") as data:
                        expected_digest = file_digest(data, "sha256").hexdigest()
                    checksums = directory / "checksums.txt"
                    checksums.write_text(f"{expected_digest}  {archive.name}\n")
                    release_path = f"/tmp/talos-release-fixture/download/v{version}"
                    result = await environment.exec(f"mkdir -p {release_path}")
                    if result.return_code:
                        raise RuntimeError("Could not stage the local release mirror")
                    for asset in (archive, checksums, ROOT / "deploy/install/install.sh"):
                        await environment.upload_file(asset, f"{release_path}/{asset.name}")
                    release = dict(VERSION=version, RELEASE_BASE="file:///tmp/talos-release-fixture")
                with patch.multiple(arena_agent, **release) if release else nullcontext():
                    await agent.setup(environment)
                    version = arena_agent.VERSION
                try:
                    await agent.run("Run the controlled Bash tool and return its result.", environment, context)
                finally:
                    await environment.download_file("/tmp/arena-model.log", output / "model-server.log")
                result = await environment.exec("cat /tmp/arena-smoke-result")
                assert result.return_code == 0 and result.stdout == "ARENA_SMOKE_TOOL_OK", result
                trace = json.loads((paths.agent_dir / "trajectory.json").read_text())
                assert TrajectoryValidator().validate(trace), "Invalid ATIF"
                calls = [step for step in trace["steps"] if step.get("tool_calls")]
                assert len(calls) == 1, calls
                assert calls[0]["observation"]["results"][0]["source_call_id"] == calls[0]["tool_calls"][0]["tool_call_id"]
                if replay_field:
                    assert calls[0]["reasoning_content"] == "".join(reasoning_chunks), calls[0]
                assert "ARENA_SMOKE_DONE" in (paths.agent_dir / "talos.stdout.txt").read_text()
                assert context.n_input_tokens == 200 and context.n_output_tokens == 20, context
                provenance = json.loads((paths.agent_dir / "arena-provenance.json").read_text())
                assert provenance["provider"] == (provider or "deepseek"), provenance
                assert provenance["version"] == version and provenance["source"] == arena_agent.CONFIG_SOURCE, provenance
                if expected_digest is not None:
                    assert provenance["product_sha256"] == expected_digest, provenance
                assert trace["agent"]["model_name"] == f"{provider or 'deepseek'}/{model_id}", trace["agent"]
                first_log = (paths.agent_dir / "provider-logs/talos.log").read_text().splitlines()[0]
                assert "fields" in json.loads(first_log), "Provider logs must remain structured"
                result = await environment.exec(
                    "cd /installed-agent/talos && test ! -e model.json && test ! -e model.env && sha256sum arena-talos.yaml")
                assert result.return_code == 0 and result.stdout.split()[0] == provenance["config_sha256"], result
                startup = output / "arena-startup.yaml"
                await environment.download_file("/installed-agent/talos/arena-talos.yaml", startup)
                assert provenance["config_sha256"] == sha256(startup.read_bytes()).hexdigest()
                config = json.loads(startup.read_text())
                execution = config["worker"] if "worker" in config else config
                assert execution["memory"]["reflection_enabled"] is False
                assert execution["agent"]["kernel"]["output"] == {"max_tokens": 131072, "upper_limit": 131072}
                assert config["logging"]["upstream_request_id"] is False
                summary = {"status": "passed", "controlled_model": True, "release": version, "evidence_dir": str(output),
                           "reasoning_effort": effort, "steps": len(trace["steps"]),
                           "context": context.model_dump(), "provenance": provenance}
                if replay_field:
                    summary["reasoning_replay_field"] = replay_field
                (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
                print(json.dumps(summary))
        finally:
            async with asyncio.timeout(60):
                await environment.stop(delete=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path,
                        default=ROOT / "output/arena/hosted-smoke" / uuid.uuid4().hex,
                        help="New evidence directory; must not already exist")
    parser.add_argument("--provider", choices=("baseten",), help="Exercise the Baseten catalog against loopback")
    parser.add_argument("--baseten-model", choices=BASETEN_REPLAY_FIELDS, default="zai-org/GLM-5.3",
                        help="Baseten model whose reasoning replay is checked")
    parser.add_argument("--product", type=Path, help="Exercise a locally built Linux product archive")
    parser.add_argument("--dockerfile", type=Path, default=SMOKE_DOCKERFILE,
                        help="Smoke container Dockerfile compatible with the product build")
    options = parser.parse_args()
    asyncio.run(smoke(options.output.resolve(), options.provider, options.product,
                      options.baseten_model, options.dockerfile))
