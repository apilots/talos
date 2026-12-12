"""Standalone Runta Arena entry point using the released Talos Bench runtime."""

import asyncio
import copy
from dataclasses import replace
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import shlex
import shutil
import sys
from tempfile import TemporaryDirectory
from urllib.request import urlopen

from harbor.agents.agent_auth_resolution import ModelConnectionSpec
from harbor.agents.base import BaseAgent
from harbor.agents.capabilities import AgentCapabilities
from harbor.models.model_api_format import ModelApiFormat


VERSION = "0.1.20"
DEFAULT_PROVIDER = "deepseek"
MIN_NATIVE_ENV_VERSION = (0, 1, 20)
API_KEY_ENV = {
    "deepseek": "TALOS_LLM_DEEPSEEK_API_KEY",
    "baseten": "TALOS_LLM_CUSTOM_BASETEN_API_KEY",
}
# The renderer pins the catalog and shared runtime for a standalone upload.
CONFIG_SOURCE = None
CONFIG_FILES = {}
RELEASE_BASE = "https://github.com/apilots/talos/releases"
RUNTIME_FILES = ("run_talos.py", "atif.py", "payload.py")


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
    if CONFIG_SOURCE:
        root = f"https://raw.githubusercontent.com/apilots/talos/{CONFIG_SOURCE}"
        for name, checksum in CONFIG_FILES.items():
            download(f"{root}/{name}", directory / Path(name).name, checksum, 512 * 1024)
    else:
        source = Path(__file__).resolve()
        catalog = source.parent.parent.parent / "conf/talos-bench.yaml"
        if not catalog.is_file():
            raise RuntimeError("Render the standalone Arena adapter with a pinned Talos configuration")
        shutil.copyfile(catalog, directory / "talos-bench.yaml")
        for name in RUNTIME_FILES:
            shutil.copyfile(source.with_name(name), directory / name)
    return directory


def benchmark_configuration(installed, catalog):
    """Apply benchmark inputs to the installed release's native configuration shape."""
    result = copy.deepcopy(installed)
    execution = result["worker"] if "worker" in result else result
    source = catalog["worker"]
    execution["llm"] = copy.deepcopy(source["llm"])
    if "worker" not in result:
        # The pinned v0.1.20 adapter consumes its released Provider contract.
        providers = [value for key, value in execution["llm"].items()
                     if isinstance(value, dict) and key != "custom_providers"]
        providers.extend(execution["llm"].get("custom_providers", {}).values())
        for provider in providers:
            provider.pop("http_retry", None)
    execution.setdefault("memory", {})["reflection_enabled"] = source["memory"]["reflection_enabled"]
    agent = execution.setdefault("agent", {})
    agent["inner_model"] = copy.deepcopy(source["agent"]["inner_model"])
    agent.setdefault("kernel", {})["output"] = copy.deepcopy(source["agent"]["kernel"]["output"])
    ingress = result["server"] if "worker" in result else result
    ingress.setdefault("gateway", {})["auth"] = False
    result.setdefault("logging", {}).update(catalog["logging"])
    cloud = result.setdefault("common", {}).setdefault("cloud", {}) if "worker" in result else result.setdefault("cloud", {})
    for key in ("api_base_url", "agent_base_url", "web_base_url"):
        cloud[key] = catalog["common"]["cloud"][key]
    return result


def installation_command(remote):
    url = f"{RELEASE_BASE}/download/v{VERSION}/install.sh"
    installer = f"{remote}/install.sh"
    protocol = "file" if url.startswith("file:") else "https"
    download_installer = shlex.join([
        "curl", "--proto", f"={protocol}", "--tlsv1.2", "-fsSL", url, "-o", installer,
    ])
    install = shlex.join([
        "env", f"TALOS_RELEASE_BASE_URL={RELEASE_BASE}", f"TALOS_INSTALL_ROOT={remote}/release",
        f"TALOS_BIN_DIR={remote}/bin", "sh", installer, "--version", VERSION,
    ])
    commands = [
        shlex.join(["mkdir", "-p", remote]), download_installer, install,
        shlex.join(["rm", installer]), shlex.join([f"{remote}/bin/talos", "--version"]),
        shlex.join(["cat", f"{remote}/release/current/.talos-release-checksum"]),
    ]
    return " && ".join(commands)


def load_payload(product):
    spec = importlib.util.spec_from_file_location("talos_arena_payload", product / "payload.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def talos_environment(connection, effort):
    return {name: value for name, value in {
        "TALOS_LLM_PROVIDER": connection.provider,
        "TALOS_LLM_MODEL": connection.model_id,
        "TALOS_LLM_BASE_URL": connection.execution_base_url,
        "TALOS_LLM_REASONING_EFFORT": "light" if effort == "low" else effort,
    }.items() if value is not None}


class CustomAgent(BaseAgent):
    capabilities = AgentCapabilities(base_url=True, reasoning_effort=True, atif=True)
    MODEL_CONNECTION = ModelConnectionSpec(
        default_provider=DEFAULT_PROVIDER,
        supported_api_formats=[ModelApiFormat.OPENAI_CHAT_COMPLETIONS],
        default_api_format_by_provider={"default": ModelApiFormat.OPENAI_CHAT_COMPLETIONS},
    )

    def __init__(self, *args, reasoning_effort=None, **kwargs):
        super().__init__(*args, reasoning_effort=reasoning_effort, **kwargs)
        self.effort = reasoning_effort
        self._directory = None
        self.product = None
        self.payload = None

    @classmethod
    def resolve_model_connection_config(cls, model_name, resolve_env, *, kwargs=None, spec=None, **options):
        spec = spec or cls.MODEL_CONNECTION
        explicit_provider = (kwargs or {}).get("provider")
        if explicit_provider is not None:
            spec = replace(spec, default_provider=explicit_provider)
        provider = spec.default_provider
        if provider not in API_KEY_ENV:
            raise ValueError("Talos Arena supports deepseek and baseten providers")
        connection = super().resolve_model_connection_config(
            model_name, resolve_env, kwargs=kwargs, spec=spec, **options)
        if connection.provider != provider:
            raise ValueError("The model provider conflicts with the selected Talos provider")
        return connection

    @staticmethod
    def name():
        return "talos"

    def version(self):
        return VERSION

    async def setup(self, environment):
        if tuple(map(int, VERSION.partition("-")[0].split("."))) < MIN_NATIVE_ENV_VERSION:
            raise RuntimeError("Pin a Talos release with native model environment overrides before running Arena")
        self.logs_dir.mkdir(parents=True, exist_ok=True)
        connection = self.model_connection
        self.talos_env = talos_environment(connection, self.effort)
        if not connection.api_key:
            raise ValueError("The Arena catalog needs an API credential from Harbor for the selected provider")
        if any(char in connection.api_key for char in "\r\n"):
            raise ValueError("Talos Arena credential contains a newline")
        result = await environment.exec("uname -m")
        machine = (result.stdout or "").strip()
        if result.return_code or machine not in {"x86_64", "aarch64"}:
            raise RuntimeError("Talos Arena requires native Linux amd64 or arm64")
        self._directory = TemporaryDirectory(prefix="talos-arena-")
        self.product = await asyncio.to_thread(prepare_runtime, Path(self._directory.name))
        self.payload = load_payload(self.product)
        result = await environment.exec(
            "command -v python3 >/dev/null && command -v curl >/dev/null && "
            "test -s /etc/ssl/certs/ca-certificates.crt",
            user="root")
        if result.return_code:
            result = await environment.exec(
                "apt-get update && apt-get install -y --no-install-recommends python3 curl ca-certificates",
                user="root")
            if result.return_code:
                raise RuntimeError("Talos task dependencies could not be installed")
        result = await environment.exec(installation_command(self.payload.REMOTE),
                                        user="root", timeout_sec=180)
        (self.logs_dir / "installation.log").write_text((result.stdout or "") + (result.stderr or ""))
        lines = (result.stdout or "").strip().splitlines()
        if (result.return_code or len(lines) < 2 or lines[-2] != f"talos {VERSION}"
                or not re.fullmatch(r"[0-9a-f]{64}", lines[-1])):
            raise RuntimeError("The official Talos installer did not install the pinned release")
        await environment.upload_file(self.product / "run_talos.py", f"{self.payload.REMOTE}/run_talos.py")
        import yaml
        catalog = self.product / "talos-bench.yaml"
        installed = self.product / "installed-talos.yaml"
        await environment.download_file(f"{self.payload.REMOTE}/release/current/conf/talos.yaml", installed)
        startup = self.product / "arena-talos.yaml"
        startup.write_text(json.dumps(benchmark_configuration(
            yaml.safe_load(installed.read_text()), yaml.safe_load(catalog.read_text())), indent=2) + "\n")
        await environment.upload_file(startup, f"{self.payload.REMOTE}/arena-talos.yaml")
        # Talos also loads environment values from its private dotenv. Use it for
        # the credential so Harbor never has to place the key in an exec command.
        dotenv = self.product / "model.env"
        dotenv.touch(mode=0o600)
        dotenv.write_text(f'{API_KEY_ENV[connection.provider]}="{connection.api_key}"\n')
        try:
            await environment.upload_file(dotenv, f"{self.payload.REMOTE}/model.env")
        finally:
            dotenv.unlink()
        (self.logs_dir / "arena-provenance.json").write_text(json.dumps({
            "version": VERSION, "source": CONFIG_SOURCE, "machine": machine,
            "product_sha256": lines[-1],
            "runtime_sha256": {name: hashlib.sha256((self.product / name).read_bytes()).hexdigest()
                               for name in RUNTIME_FILES},
            "provider": connection.provider, "model_override": self.talos_env.get("TALOS_LLM_MODEL"),
            "config_sha256": hashlib.sha256(startup.read_bytes()).hexdigest(),
            "api_format": str(connection.model_api_format),
            "reasoning_effort_override": self.talos_env.get("TALOS_LLM_REASONING_EFFORT"),
        }, indent=2) + "\n")

    async def run(self, instruction, environment, context):
        failure = None
        try:
            command = self.payload.command(self.environment_logs_dir, "arena", instruction,
                                           include_content=True)
            result = await environment.exec(command, env=self.talos_env)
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
