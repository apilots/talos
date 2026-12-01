"""Standalone Runta Arena entry point using the released Talos Bench runtime."""

import asyncio
from dataclasses import replace
import hashlib
import importlib.util
import json
from pathlib import Path
import sys
import shlex
import shutil
from tempfile import TemporaryDirectory
from urllib.request import urlopen

from harbor.agents.agent_auth_resolution import ModelConnectionSpec, ProviderAccess
from harbor.agents.base import BaseAgent
from harbor.agents.capabilities import AgentCapabilities
from harbor.models.model_api_format import ModelApiFormat


VERSION = "0.1.19"
DEFAULT_PROVIDER = "deepseek"
# The renderer pins the catalog and shared resolver for a standalone upload.
CONFIG_SOURCE = None
CONFIG_FILES = {}
SOURCE = "d8ff8a7278f482602ce35dbad77ee1e122c17996"
RELEASE_ROOT = f"https://github.com/apilots/talos/releases/download/v{VERSION}"
SOURCE_ROOT = f"https://raw.githubusercontent.com/apilots/talos/{SOURCE}/talos-bench/runtime"
PRODUCTS = {
    "x86_64": ("amd64", "9d5f01a8a2188c9ae57d87be63c87962843fc9efef028b31905939c4b8ac554a"),
    "aarch64": ("arm64", "79db86dbf116583b04fe142bd44e2c45648d8e2ef029b3d5ef218140237a5a61"),
}
RUNTIME_FILES = {
    "run_talos.py": "2a8c904fc5dc77ba547d9f11628fe43c2b2bfa21095c6c5c96ed078a36a95ab9",
    "atif.py": "3b7152af2ca6228d4dd7476db0f97bfc57d16a95813075d7226ee387b2bc1e0f",
    "delegation_watch.py": "0efeef5f6ad066bb04c355188a4cbe335af6c038355eeb967e235b333a3ba4e6",
}


def download(url, destination, expected_sha256, limit):
    """Download a bounded artifact and verify its pinned checksum before use."""
    digest = hashlib.sha256()
    size = 0
    with urlopen(url, timeout=60) as response, destination.open("wb") as output:
        while chunk := response.read(1024 * 1024):
            size += len(chunk)
            if size > limit:
                raise ValueError("Talos artifact exceeds the download limit")
            digest.update(chunk)
            output.write(chunk)
    if digest.hexdigest() != expected_sha256:
        raise ValueError("Talos artifact checksum mismatch")


def prepare_runtime(directory):
    for name, checksum in RUNTIME_FILES.items():
        download(f"{SOURCE_ROOT}/{name}", directory / name, checksum, 128 * 1024)
    if CONFIG_SOURCE:
        root = f"https://raw.githubusercontent.com/apilots/talos/{CONFIG_SOURCE}"
        for name, checksum in CONFIG_FILES.items():
            download(f"{root}/{name}", directory / Path(name).name, checksum, 512 * 1024)
    else:
        source = Path(__file__).resolve()
        catalog = source.parent.parent.parent / "conf/talos.yaml"
        if not catalog.is_file():
            raise RuntimeError("Render the standalone Arena adapter with a pinned Talos configuration")
        shutil.copyfile(catalog, directory / "talos.yaml")
        shutil.copyfile(source.with_name("payload.py"), directory / "payload.py")
    return directory


def installation_command(machine, remote):
    architecture, checksum = PRODUCTS[machine]
    url = f"{RELEASE_ROOT}/Talos-TUI-{VERSION}-linux-{architecture}.tar.gz"
    script = f"""import hashlib
from pathlib import Path
from urllib.request import urlopen
with urlopen({url!r}, timeout=60) as response:
    data = response.read(64 * 1024 * 1024 + 1)
if len(data) > 64 * 1024 * 1024:
    raise ValueError("Talos artifact exceeds the download limit")
if hashlib.sha256(data).hexdigest() != {checksum!r}:
    raise ValueError("Talos artifact checksum mismatch")
Path({(remote + '/product.tar.gz')!r}).write_bytes(data)
"""
    return (f"mkdir -p {remote} && python3 -c {shlex.quote(script)} && "
            f"tar -xzf {remote}/product.tar.gz -C {remote} && "
            f"rm {remote}/product.tar.gz && {remote}/bin/talos --version")


def load_payload(product):
    spec = importlib.util.spec_from_file_location("talos_arena_payload", product / "payload.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def talos_connection(payload, catalog, connection, provider, effort):
    if connection.model_api_format != ModelApiFormat.OPENAI_CHAT_COMPLETIONS:
        raise ValueError("Talos Arena requires Chat Completions")
    if not connection.api_key:
        raise ValueError("Talos Arena requires an API credential from Harbor")
    return payload.model_configuration(
        connection.model_id, catalog, provider=provider,
        reasoning_effort="light" if effort == "low" else effort,
        base_url=connection.execution_base_url, api_key=connection.api_key,
        protocol="chat")


class CustomAgent(BaseAgent):
    capabilities = AgentCapabilities(base_url=True, reasoning_effort=True, atif=True)
    MODEL_CONNECTION = ModelConnectionSpec(
        default_provider=DEFAULT_PROVIDER,
        agent_provider_access=ProviderAccess(
            api_key_candidate_names=[],
            base_url_candidate_names=[]),
        supported_api_formats=[ModelApiFormat.OPENAI_CHAT_COMPLETIONS],
        default_api_format_by_provider={"default": ModelApiFormat.OPENAI_CHAT_COMPLETIONS},
    )

    def __init__(self, *args, provider=None, reasoning_effort=None, **kwargs):
        self.provider = provider if provider is not None else DEFAULT_PROVIDER
        super().__init__(*args, provider=self.provider, reasoning_effort=reasoning_effort, **kwargs)
        self.effort = reasoning_effort
        self._directory = None
        self.product = None
        self.payload = None

    @classmethod
    def resolve_model_connection_config(cls, model_name, resolve_env, *, kwargs=None, spec=None, **options):
        provider = (kwargs or {}).get("provider")
        if provider is not None:
            spec = replace(spec or cls.MODEL_CONNECTION, default_provider=provider)
        return super().resolve_model_connection_config(
            model_name, resolve_env, kwargs=kwargs, spec=spec, **options)

    @staticmethod
    def name():
        return "talos"

    def version(self):
        return VERSION

    async def setup(self, environment):
        self.logs_dir.mkdir(parents=True, exist_ok=True)
        result = await environment.exec("uname -m")
        machine = (result.stdout or "").strip()
        if result.return_code or machine not in PRODUCTS:
            raise RuntimeError("Talos Arena requires native Linux amd64 or arm64")
        self._directory = TemporaryDirectory(prefix="talos-arena-")
        self.product = await asyncio.to_thread(prepare_runtime, Path(self._directory.name))
        self.payload = load_payload(self.product)
        connection = talos_connection(self.payload, self.product / "talos.yaml",
                                      self.model_connection, self.provider, self.effort)
        result = await environment.exec(
            "command -v python3 >/dev/null && test -s /etc/ssl/certs/ca-certificates.crt",
            user="root")
        if result.return_code:
            result = await environment.exec(
                "apt-get update && apt-get install -y --no-install-recommends python3 ca-certificates",
                user="root")
            if result.return_code:
                raise RuntimeError("Talos task dependencies could not be installed")
        result = await environment.exec(installation_command(machine, self.payload.REMOTE),
                                        user="root", timeout_sec=180)
        (self.logs_dir / "installation.log").write_text((result.stdout or "") + (result.stderr or ""))
        if result.return_code or (result.stdout or "").strip() != f"talos {VERSION}":
            raise RuntimeError("Installed Talos version does not match the pinned release")
        for name in ("run_talos.py", "delegation_watch.py"):
            await environment.upload_file(self.product / name, f"{self.payload.REMOTE}/{name}")
        llm, credential = connection
        config = self.product / "model.json"
        dotenv = self.product / "model.env"
        config.write_text(json.dumps(llm))
        dotenv.touch(mode=0o600)
        dotenv.write_text(credential + "\n")
        await environment.upload_file(config, f"{self.payload.REMOTE}/model.json")
        try:
            await environment.upload_file(dotenv, f"{self.payload.REMOTE}/model.env")
        finally:
            dotenv.unlink()
        settings = (llm.get("custom_providers") or llm)[llm["provider"]]
        model = next(item for item in settings["models"] if item["id"] == llm["model"])
        (self.logs_dir / "arena-provenance.json").write_text(json.dumps({
            "version": VERSION, "source": SOURCE, "machine": machine,
            "product_sha256": PRODUCTS[machine][1], "runtime_sha256": RUNTIME_FILES,
            "provider": llm["provider"], "model": llm["model"],
            "config_source": CONFIG_SOURCE, "config_sha256": hashlib.sha256(
                (self.product / "talos.yaml").read_bytes()).hexdigest(),
            "payload_sha256": hashlib.sha256((self.product / "payload.py").read_bytes()).hexdigest(),
            "api_format": str(self.model_connection.model_api_format),
            "reasoning_effort": model.get("reasoning_effort"),
        }, indent=2) + "\n")

    async def run(self, instruction, environment, context):
        failure = None
        try:
            command = self.payload.command(self.environment_logs_dir, "real", instruction,
                                           include_content=True)
            result = await environment.exec(command)
            if result.return_code:
                raise RuntimeError(f"Talos exited with code {result.return_code}; inspect agent logs")
        except BaseException as error:
            failure = error
            raise
        finally:
            try:
                await self._collect(environment, context)
            except Exception:
                if failure is None:
                    raise
                self.logger.exception("Talos evidence collection failed after execution failure")
            finally:
                if self._directory is not None:
                    self._directory.cleanup()

    async def _collect(self, environment, context):
        async with asyncio.timeout(60):
            await environment.download_dir(str(self.environment_logs_dir), self.logs_dir)
        self.payload.populate_usage(self.logs_dir, context)
        export = "from pathlib import Path; from atif import export_atif; import sys; export_atif(Path(sys.argv[1]))"
        process = await asyncio.create_subprocess_exec(
            sys.executable, "-c", export, str(self.logs_dir.resolve()),
            cwd=self.product, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        try:
            async with asyncio.timeout(30):
                _, stderr = await process.communicate()
        except BaseException:
            if process.returncode is None:
                process.kill()
            await process.wait()
            raise
        if process.returncode:
            (self.logs_dir / "atif-export.stderr.txt").write_bytes(stderr)
            raise RuntimeError("Talos ATIF export failed; inspect atif-export.stderr.txt")
