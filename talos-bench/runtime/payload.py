"""Talos product, model configuration, and evidence shared by benchmark runners."""

import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
from tempfile import TemporaryDirectory

REMOTE = "/installed-agent/talos"
METRICS_PREFIX = "TALOS_EXEC_METRICS "


async def upload_fixture(environment, remote_dir):
    here = Path(__file__).resolve()
    sibling_helper = here.with_name("mockllm.py")
    if sibling_helper.is_file():
        mock_helper = sibling_helper
        repo_root = None
    else:
        repo_root = here.parents[2]
        mock_helper = repo_root / "talos-rs/crates/common/llm/mock/python/mockllm.py"
    spec = importlib.util.spec_from_file_location("talos_llm_mock_helper", mock_helper)
    helper_mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper_mod)
    with helper_mod.linux_mockllm_bin(repo_root=repo_root) as mock_bin:
        await environment.upload_file(mock_helper, f"{remote_dir}/mockllm.py")
        await environment.upload_file(mock_bin, f"{remote_dir}/mockllm")
    chmod_result = await environment.exec(f"chmod 755 {shlex.quote(f'{remote_dir}/mockllm')}", user="root")
    if chmod_result.return_code:
        raise RuntimeError(f"Could not mark {remote_dir}/mockllm executable")
    await environment.upload_file(here.with_name("fixture.py"), f"{remote_dir}/fixture.py")


async def upload_payload(environment, product, *, connection=None, fixture=None, mcp_config=None):
    result = await environment.exec(f"mkdir -p {REMOTE}", user="root")
    if result.return_code:
        raise RuntimeError("Could not create the Talos installation directory")
    await environment.upload_dir(product, REMOTE)
    await environment.upload_file(Path(__file__).with_name("run_talos.py"), f"{REMOTE}/run_talos.py")
    await environment.upload_file(Path(__file__).with_name("delegation_watch.py"), f"{REMOTE}/delegation_watch.py")
    if mcp_config is not None:
        await environment.upload_file(mcp_config, f"{REMOTE}/mcp.json")
    if fixture is not None:
        await upload_fixture(environment, REMOTE)
        await environment.upload_file(fixture, f"{REMOTE}/bench_fixture.py")
        return
    llm, credential = connection
    with TemporaryDirectory(prefix="talos-bench-model-") as directory:
        config = Path(directory) / "model.json"
        dotenv = Path(directory) / "model.env"
        config.write_text(json.dumps(llm))
        dotenv.touch(mode=0o600)
        dotenv.write_text(credential + "\n")
        await environment.upload_file(config, f"{REMOTE}/model.json")
        await environment.upload_file(dotenv, f"{REMOTE}/model.env")


def command(logs_dir, mode, instruction, *, include_content=False, capture=None, run_id=None):
    args = ["python3", f"{REMOTE}/run_talos.py"]
    if include_content:
        args.append("--include-content")
    if capture:
        args.extend(("--capture", capture))
    if run_id:
        args.extend(("--run-id", run_id))
    return shlex.join([*args, "--", str(logs_dir), mode, instruction])


def cancel_command(logs_dir, run_id):
    return shlex.join(["python3", f"{REMOTE}/run_talos.py", "--stop", "--run-id", run_id, "--", str(logs_dir)])


def model_configuration(selected_model, config, dotenv=None, *, provider=None,
                        reasoning_effort=None, base_url=None):
    import yaml

    configured = yaml.safe_load(Path(config).read_text())["llm"]
    selected_provider, separator, model = (selected_model or "").partition(":")
    if separator:
        if not selected_provider or not model:
            raise ValueError("Select a Talos model as provider:model")
        if provider and provider != selected_provider:
            raise ValueError("The model provider conflicts with the selected Talos provider")
        provider = selected_provider
    else:
        model = selected_provider
    provider = provider or configured["provider"]
    llm = {"provider": provider}
    if provider in configured.get("custom_providers", {}):
        connection = configured["custom_providers"][provider]
        llm["custom_providers"] = {provider: connection}
    else:
        connection = configured.get(provider)
        if not isinstance(connection, dict):
            raise ValueError(f"Provider {provider} is missing from the Talos configuration")
        llm[provider] = connection
    models = connection["models"]
    if not model:
        model = configured["model"] if provider == configured["provider"] else models[0]["id"]
    llm["model"] = model
    model_entry = next((entry for entry in models if entry["id"] == model), None)
    if model_entry is None:
        raise ValueError(f"Model {provider}:{model} is missing from the Talos configuration")
    if base_url:
        connection["base_url"] = base_url
    if reasoning_effort:
        allowed = model_entry.get("reasoning_efforts")
        if not model_entry.get("reasoning") or (allowed is not None and reasoning_effort not in allowed):
            raise ValueError(f"Model {provider}:{model} does not support reasoning effort {reasoning_effort}")
        model_entry["reasoning_effort"] = reasoning_effort
    placeholder = re.fullmatch(r"\$\{(TALOS_[A-Z0-9_]+)\}", connection.get("api_key") or "")
    if placeholder is None:
        raise ValueError(f"Provider {provider} needs a Talos dotenv reference for its API key")
    key = placeholder[1]
    if dotenv is None:
        legacy_key = key.removeprefix("TALOS_LLM_")
        env_key = legacy_key.removeprefix("CUSTOM_") if provider in llm.get("custom_providers", {}) else legacy_key
        value = os.environ.get(key) or os.environ.get(env_key) or os.environ.get(legacy_key)
        if not value:
            raise ValueError(f"Set {env_key} for the selected Talos provider")
        if not base_url:
            for alias in (env_key, legacy_key):
                env_url = os.environ.get(f"{alias.removesuffix('_API_KEY')}_BASE_URL")
                if env_url:
                    connection["base_url"] = env_url
                    break
        quoted_value = json.dumps(value).replace("$", r"\$")
        return llm, f"{key}={quoted_value}"
    # Transfer only the matching assignment; Talos parses its value.
    credential = next((line for line in reversed(Path(dotenv).read_text().splitlines())
                       if re.fullmatch(rf"\s*(?:export )?{key}\s*=.+", line)), None)
    if credential is None:
        raise ValueError(f"Missing {key} in the supplied Talos dotenv")
    return llm, credential


def resolve_model(product, model_name, talos_model, talos_config, talos_dotenv):
    provider = os.environ.get("TALOS_BENCH_PROVIDER")
    base_url = os.environ.get("TALOS_BENCH_BASE_URL")
    effort = os.environ.get("TALOS_BENCH_REASONING_EFFORT")
    if not any((model_name, talos_model, talos_config, talos_dotenv, provider, base_url, effort)):
        return None
    selected = talos_model or (model_name and model_name.replace("/", ":", 1))
    return model_configuration(selected, talos_config or product / "conf/talos.yaml", talos_dotenv,
                               provider=provider, base_url=base_url, reasoning_effort=effort)


def cli_log_lines(logs_dir):
    stderr = logs_dir / "talos.stderr.txt"
    return stderr.read_text().splitlines() if stderr.is_file() else []


def run_metrics(lines):
    for line in reversed(lines):
        if line.startswith(METRICS_PREFIX):
            return json.loads(line[len(METRICS_PREFIX):])
    return None


def interrupted_events(logs_dir):
    """Read complete native event lines; retain an explicit audit of a torn final write."""
    raw = (logs_dir / "talos-events.jsonl").read_bytes()
    lines = raw.splitlines(keepends=True)
    trailing = len(lines.pop()) if lines and not lines[-1].endswith(b"\n") else 0
    events = [json.loads(line) for line in lines]
    if not events:
        raise ValueError("No completed native event records are available")
    identity = events[0]["identity"]
    if any(event["identity"] != identity for event in events):
        raise ValueError("Native events contain different turn identities")
    (logs_dir / "event-journal-status.json").write_text(json.dumps({
        "complete_records": len(events), "truncated_trailing_bytes": trailing,
        "terminal_event_observed": any(e["payload"]["type"] in ("turnCompleted", "turnFailed") for e in events),
    }, indent=2) + "\n")
    return events


def populate_usage(logs_dir, context):
    if (logs_dir / "provider-logs").is_dir():
        # The standalone Arena entry stages its helpers outside the Python import path.
        spec = importlib.util.spec_from_file_location("talos_bench_run_talos", Path(__file__).with_name("run_talos.py"))
        runner = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(runner)
        runner.capture_provider_http_failures(None, logs_dir)
    metrics = run_metrics(cli_log_lines(logs_dir))
    if metrics is None and (logs_dir / "talos-events.jsonl").is_file():
        events = interrupted_events(logs_dir)
        metrics = next((event["payload"]["data"] for event in reversed(events)
                        if event["payload"]["type"] == "metricsUpdated"), None)
    if metrics is not None:
        usage = metrics["usage"]
        context.n_input_tokens = usage["input_tokens"]
        context.n_output_tokens = usage["output_tokens"]
        context.n_cache_tokens = usage["cache_read_input_tokens"]
        # Harbor and Pier have no cache-write field in their current AgentContext.
        (logs_dir / "usage.json").write_text(json.dumps(usage, indent=2) + "\n")
