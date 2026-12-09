"""Run Talos in the task directory with a fresh anonymous runtime."""

import argparse
import ctypes
from contextlib import nullcontext
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time

PRODUCT = Path(__file__).resolve().parent
WORKSPACE = Path.cwd()
SUBMISSIONS = Path("/logs/artifacts")


def cancel_marker(logs, run_id):
    if not re.fullmatch(r"[0-9a-f]{32}", run_id):
        raise ValueError("Invalid Bench run ID")
    return logs / f".cancel-{run_id}"


def process_snapshot():
    processes = {}
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = path.read_text().rsplit(")", 1)[1].split()
            processes[int(path.parent.name)] = (int(fields[1]), int(fields[19]), fields[0])
        except (FileNotFoundError, ProcessLookupError):
            continue
    return processes


def stop_run(logs, run_id):
    """Stop only the tagged runner and its descendants before verification."""
    logs.mkdir(parents=True, exist_ok=True)
    cancel_marker(logs, run_id).touch()
    roots = []
    script = os.fsencode(Path(__file__).resolve())
    for pid, identity in process_snapshot().items():
        try:
            args = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
        except (FileNotFoundError, ProcessLookupError):
            continue
        if b"--" in args:
            args = args[:args.index(b"--")]
        if script in args and b"--stop" not in args and b"--run-id" in args:
            if args[args.index(b"--run-id") + 1] == run_id.encode():
                roots.append((pid, identity))
    stopped = stop_processes(roots)
    if (logs / f".cleanup-failed-{run_id}").exists():
        raise RuntimeError("The Talos runner lost ownership of its descendants during cleanup")
    (logs / "cancellation.json").write_text(json.dumps({
        "run_id": run_id, "stopped_pids": [pid for pid, _ in stopped],
        "signal": "SIGKILL", "live_processes": [],
    }, indent=2) + "\n")


def stop_processes(roots, *, owner=None):
    stopped = []
    pending = roots[:]
    deadline = time.monotonic() + 5
    while True:
        if not pending:
            # Discover the next generation only after freezing its parents.
            frozen = {(pid, info[1]) for pid, info in stopped}
            parents = {pid for pid, _ in stopped}
            if owner is not None:
                parents.add(owner)
            pending = [(pid, info) for pid, info in process_snapshot().items()
                       if info[0] in parents and (pid, info[1]) not in frozen and info[2] != "Z"]
            if not pending:
                break
        pid, identity = pending.pop()
        current = process_snapshot().get(pid)
        if current is None or current[1] != identity[1] or current[2] == "Z":
            continue
        try:
            os.kill(pid, signal.SIGSTOP)
        except ProcessLookupError:
            continue
        stopped.append((pid, identity))
        while True:
            current = process_snapshot().get(pid)
            if current is None or current[1] != identity[1] or current[2] in ("T", "t", "Z"):
                break
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Could not freeze Bench process {pid}")
            time.sleep(0.01)
    for pid, identity in reversed(stopped):
        current = process_snapshot().get(pid)
        if current is not None and current[1] == identity[1]:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    while True:
        current = process_snapshot()
        alive = [pid for pid, identity in stopped if pid in current
                 and current[pid][1] == identity[1] and current[pid][2] != "Z"]
        if not alive:
            break
        if time.monotonic() >= deadline:
            raise RuntimeError(f"Bench cancellation left live processes: {alive}")
        time.sleep(0.02)
    return stopped


def capture_patch(destination, baseline, index):
    git = ["git", "-C", str(WORKSPACE)]
    environment = dict(os.environ, GIT_INDEX_FILE=str(index))
    subprocess.run([*git, "read-tree", baseline], env=environment, check=True)
    subprocess.run([*git, "add", "-A"], env=environment, check=True)
    with destination.open("wb") as patch:
        subprocess.run([*git, "diff", "--cached", "--binary", "--no-ext-diff", "--no-textconv",
                        baseline, "--"], env=environment, stdout=patch, check=True)


def capture_answer(destination, logs):
    stdout = (logs / "talos.stdout.txt").read_bytes()
    lines = stdout.splitlines(keepends=True)
    if lines:
        try:
            footer = json.loads(lines[-1])
        except ValueError:
            footer = None
        if isinstance(footer, dict) and footer.keys() == {"sessionId", "turnId", "status"}:
            identity = json.loads((logs / "talos-trajectory.json").read_text())["identity"]
            if footer == {**identity, "status": "completed"}:
                stdout = b"".join(lines[:-1])
    destination.write_bytes(stdout)


def scrub_durable_request_ids(logs):
    """Strip legacy request IDs from the shareable native log copy."""
    for path in (logs / "provider-logs").glob("talos*.log*"):
        if not path.is_file() or path.is_symlink():
            continue
        lines = path.read_text(errors="replace").splitlines(keepends=True)
        clean = []
        for line in lines:
            if "upstream_request_id" not in line:
                clean.append(line)
                continue
            try:
                event = json.loads(line)
            except ValueError:
                # A forced stop can leave a partial record; don't export a partial ID.
                continue
            fields = event.get("fields") if isinstance(event, dict) else None
            if isinstance(fields, dict):
                fields.pop("upstream_request_id", None)
                fields.pop("upstream_request_id_sha256", None)
                if isinstance(fields.get("context"), str):
                    fields["context"] = re.sub(r"\bupstream_request_id(?:_sha256)?=[A-Za-z0-9_.-]+",
                                               "upstream_request_id=[omitted]", fields["context"])
            clean.append(json.dumps(event) + "\n")
        if clean != lines:
            temporary = path.with_name("." + path.name + ".redacted")
            temporary.write_text("".join(clean))
            temporary.replace(path)


def capture_provider_http_failures(home, logs):
    scrub_durable_request_ids(logs)
    failures = []
    failure_phases = {"transport_failure": "send",
                      "response_body_failure": "body", "stream_failure": "stream"}
    paths = list((logs / "provider-logs").glob("talos*.log*"))
    if home is not None:
        paths.extend((home / "logs").glob("talos*.log*"))
    for path in sorted({path.resolve() for path in paths}):
        if not path.is_file():
            continue
        for line in path.read_text(errors="replace").splitlines():
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if not isinstance(event, dict) or event.get("target") not in (
                "talos_llm_openai", "talos_llm_provider::protocol_provider", "talos_llm_provider::http",
            ):
                continue
            fields = event.get("fields")
            if not isinstance(fields, dict):
                continue
            attempt, maximum, elapsed = (fields.get(key) for key in ("attempt", "max_attempts", "elapsed_ms"))
            if not all(type(value) is int for value in (attempt, maximum, elapsed)):
                continue
            if not 1 <= attempt <= maximum or elapsed < 0:
                continue
            timestamp = event.get("timestamp")
            if not isinstance(timestamp, str):
                continue
            try:
                fraction = re.sub(r"\.(\d+)", lambda match: "." + match[1][:6].ljust(6, "0"), timestamp)
                recorded_at = datetime.fromisoformat(fraction.replace("Z", "+00:00"))
            except ValueError:
                continue
            if recorded_at.tzinfo is None:
                continue
            protocol = fields.get("protocol")
            if protocol not in ("chat", "responses", "messages"):
                continue
            record = {"timestamp": timestamp, "protocol": protocol, "attempt": attempt,
                      "max_attempts": maximum, "elapsed_ms": elapsed}
            for name in ("provider", "model"):
                if isinstance(fields.get(name), str):
                    record[name] = fields[name]
            if isinstance(fields.get("stream"), bool):
                record["stream"] = fields["stream"]
            event_type = fields.get("event")
            if not isinstance(event_type, str):
                continue
            if event_type == "http_rejection":
                status, will_retry = fields.get("http_status"), fields.get("will_retry")
                if type(status) is not int or not 100 <= status <= 599 or type(will_retry) is not bool:
                    continue
                if will_retry and (attempt >= maximum or status not in (429, 500, 502, 503, 504, 529)):
                    continue
                record.update(http_status=status, will_retry=will_retry)
            elif event_type in failure_phases:
                failure = fields.get("failure")
                if failure not in ("timeout", "connection", "transport"):
                    continue
                record.update(failure=failure, will_retry=False, phase=failure_phases[event_type])
                if event_type != "transport_failure":
                    if type(fields.get("http_status")) is int and 100 <= fields["http_status"] <= 599:
                        record["http_status"] = fields["http_status"]
            else:
                continue
            for name in ("response_headers_ms", "first_byte_ms", "last_byte_ms", "idle_ms",
                         "received_bytes", "connect_secs", "response_secs", "stream_idle_secs", "stream_total_secs"):
                if type(fields.get(name)) is int and fields[name] >= 0:
                    record[name] = fields[name]
            if type(fields.get("is_connect")) is bool:
                record["is_connect"] = fields["is_connect"]
            failures.append((recorded_at, record))
    failures = [record for _, record in sorted(failures, key=lambda item: item[0])]
    (logs / "provider-http-failures.json").write_text(json.dumps(failures, indent=2) + "\n")
    return sum(record["will_retry"] for record in failures)


def run(options, llm, secret, *, resources=PRODUCT, observe=None):
    logs = options.logs
    binary = PRODUCT / "bin/talos"
    product_bin = PRODUCT / "release/current/bin" if llm is None else binary.parent
    with (product_bin / binary.name).open("rb") as executable:
        header = executable.read(20)
    machine = platform.machine()
    elf_machine = {"aarch64": (183, "AArch64"), "x86_64": (62, "x86-64")}.get(machine)
    if (elf_machine is None or len(header) != 20 or header[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<H", header, 18)[0] != elf_machine[0]):
        raise RuntimeError(f"The Talos ELF binary must match the Linux task architecture ({machine})")
    logs.mkdir(parents=True, exist_ok=True)
    (logs / "architecture.txt").write_text(f"container={machine}\ntalos=ELF64 {elf_machine[1]}\n")

    if llm is None:
        provider = os.environ.get("TALOS_LLM_PROVIDER")
        model = os.environ.get("TALOS_LLM_MODEL")
        model_config = {"reasoning_effort": os.environ.get("TALOS_LLM_REASONING_EFFORT")}
    else:
        provider, model = llm["provider"], llm["model"]
        connection = (llm.get("custom_providers") or llm)[provider]
        model_config = next(entry for entry in connection["models"] if entry["id"] == model)
    model_key = f"{provider}:{model}" if provider and model else None
    collaboration_tools = (os.environ.get("TALOS_BENCH_COLLABORATION_TOOLS", "1")
                           if llm is not None else None)
    if collaboration_tools not in {None, "0", "1"}:
        raise ValueError("TALOS_BENCH_COLLABORATION_TOOLS must be 0 or 1")
    reflection = os.environ.get("TALOS_BENCH_MEMORY_REFLECTION", "1")
    if reflection not in {"0", "1"}:
        raise ValueError("TALOS_BENCH_MEMORY_REFLECTION must be 0 or 1")
    if llm is None and "TALOS_BENCH_MEMORY_REFLECTION" in os.environ:
        raise ValueError("TALOS_BENCH_MEMORY_REFLECTION requires a configured-model run")
    watch = os.environ.get("TALOS_BENCH_DELEGATION_WATCH") == "1" and collaboration_tools == "1"
    with tempfile.TemporaryDirectory(prefix="talos-bench-") as home:
        # Keep native warning records outside the disposable home for forced-stop collection.
        durable_logs = logs / "provider-logs"
        durable_logs.mkdir(exist_ok=True)
        (Path(home) / "logs").symlink_to(durable_logs.resolve(), target_is_directory=True)
        if secret is not None:
            dotenv = Path(home) / ".env"
            shutil.move(secret, dotenv)
            dotenv.chmod(0o600)
        config = PRODUCT / "arena-talos.yaml"
        if llm is not None:
            config = Path(home) / "conf/talos.yaml"
            config.parent.mkdir()
            config.write_text(json.dumps({
                "memory": {"reflection_enabled": reflection == "1"},
                "gateway": {"host": "127.0.0.1", "port": 8080, "auth": False},
                "workspaces": {"default_workspace_id": "default", "definitions": [
                    {"workspace_id": "default", "root_prefix": "workspace-talos"},
                ]},
                "agent": {
                    "name": "talos",
                    "inner_model": {"provider": provider, "id": model},
                    "kernel": {
                        "tools": {
                            "enable_collaboration_tools": collaboration_tools == "1",
                            "sandbox_policy": {
                                "user_permission_mode": "ask_for_approval",
                                "platform": {"linux_helper_executable": str(PRODUCT / "bin/talos-linux-sandbox-launcher")},
                            },
                        },
                        "plugins": {"sources": []},
                    },
                },
                "llm": llm,
                "logging": {"level": "warn", "format": "json", "stdout": False},
            }))
        environment = dict(os.environ, TALOS_HOME=home, TALOS_CONFIG=str(config),
                           TALOS_TUI_NO_BROWSER="1", TALOS_LOG_UPSTREAM_REQUEST_ID="0")
        if llm is None:
            environment.pop("TALOS_RESOURCE_DIR", None)
            environment["TALOS_LOG_FORMAT"] = "json"
        else:
            environment["TALOS_RESOURCE_DIR"] = str(resources)
        if (product_bin / "rg").is_file():
            environment["PATH"] = f"{product_bin}{os.pathsep}{environment.get('PATH', os.defpath)}"
            probe = subprocess.run(["rg", "--version"], env=environment, capture_output=True,
                                   text=True, check=True)
            (logs / "ripgrep-version.txt").write_text(probe.stdout)
        guidance = PRODUCT / "workspace-AGENTS.md"
        if guidance.is_file():
            workspace = Path(home) / "workspace-talos/anonymous"
            workspace.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(guidance, workspace / "AGENTS.md")
            shutil.copyfile(guidance, logs / "workspace-AGENTS.md")
        if (mcp_config := PRODUCT / "mcp.json").is_file():
            with (logs / "talos-mcp-install.log").open("w") as install_log:
                subprocess.run([str(binary), "plugin", "import-mcp", str(mcp_config)],
                               env=environment, cwd=WORKSPACE, check=True,
                               stdout=subprocess.DEVNULL, stderr=install_log)
        baseline = None
        if options.capture == "patch":
            baseline = subprocess.check_output(["git", "rev-parse", "HEAD"],
                                               cwd=WORKSPACE, text=True).strip()
        command = [str(binary), "exec", "--dangerously-skip-permissions",
                   "--trajectory", str(logs / "talos-trajectory.json")]
        if llm is not None:
            command.extend(("--model", model_key))
        if options.include_content:
            command.extend(("--transcript", str(logs / "talos-transcript.json"),
                            "--events", str(logs / "talos-events.jsonl")))
        metadata = {
            "model": model_key,
            "reasoning_effort": model_config.get("reasoning_effort"),
            "collaboration_tools": collaboration_tools == "1" if collaboration_tools is not None else None,
            "memory_reflection": reflection == "1" if llm is not None else None,
            "prices_per_million": model_config.get("cost"),
            "elapsed_seconds": None,
            "exit_code": None,
            "gateway_retries": None,
            "request_interval_ms": os.environ.get("TALOS_BENCH_OPENAI_REQUEST_INTERVAL_MS"),
            "delegation_watch": watch,
            "workspace_guidance_sha256": hashlib.sha256(guidance.read_bytes()).hexdigest() if guidance.is_file() else None,
            "version": subprocess.check_output([str(binary), "--version"], text=True).strip().removeprefix("talos "),
        }
        run_path = logs / "talos-run.json"
        run_path.write_text(json.dumps(metadata, indent=2) + "\n")
        started = time.monotonic()
        observation = observe(Path(home)) if observe else nullcontext()
        with observation:
            with (logs / "talos.stdout.txt").open("w") as stdout, (logs / "talos.stderr.txt").open("w") as stderr:
                command.extend(("--", options.instruction))
                if watch:
                    from delegation_watch import wait, worktree_signature

                    paths = list(filter(None, os.environ.get("TALOS_BENCH_WATCH_PATHS", "").split(":")))
                    signature = worktree_signature(WORKSPACE, paths)
                    with subprocess.Popen(command, env=environment, cwd=WORKSPACE, stdout=stdout, stderr=stderr) as process:
                        try:
                            exit_code = wait(process, home, logs, WORKSPACE, paths, signature)
                        finally:
                            if process.poll() is None:
                                process.kill()
                else:
                    exit_code = subprocess.run(command, env=environment, cwd=WORKSPACE, stdout=stdout, stderr=stderr).returncode
            metadata.update(elapsed_seconds=time.monotonic() - started, exit_code=exit_code)
            try:
                metadata["gateway_retries"] = capture_provider_http_failures(Path(home), logs)
            except OSError as error:
                print(f"OpenAI HTTP evidence collection failed: {type(error).__name__}", file=sys.stderr)
            final_metadata = run_path.with_suffix(".tmp")
            final_metadata.write_text(json.dumps(metadata, indent=2) + "\n")
            final_metadata.replace(run_path)
        if exit_code == 0 and options.capture:
            SUBMISSIONS.mkdir(parents=True, exist_ok=True)
            if baseline is not None:
                capture_patch(SUBMISSIONS / "submission.patch", baseline, Path(home) / "capture-index")
            else:
                capture_answer(SUBMISSIONS / "answer.txt", logs)
        return exit_code


def main(*, resources=PRODUCT, observe=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", type=Path)
    parser.add_argument("mode", choices=("fixture", "real", "arena"), nargs="?")
    parser.add_argument("instruction", nargs="?")
    parser.add_argument("--run-id")
    parser.add_argument("--stop", action="store_true")
    parser.add_argument("--include-content", action="store_true")
    parser.add_argument("--capture", choices=("patch", "answer"))
    options = parser.parse_args()
    if options.stop:
        if not options.run_id:
            parser.error("--stop requires --run-id")
        stop_run(options.logs, options.run_id)
        return 0
    if options.mode is None or options.instruction is None:
        parser.error("mode and instruction are required")
    if options.run_id and cancel_marker(options.logs, options.run_id).exists():
        return 130
    if options.run_id:
        # Keep detached tool descendants owned by this runner for timeout cleanup.
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
    if options.mode == "fixture":
        from bench_fixture import model_config

        configuration = model_config()
        secret = None
    else:
        llm = json.loads((PRODUCT / "model.json").read_text()) if options.mode == "real" else None
        configuration = nullcontext(llm)
        secret = PRODUCT / "model.env"
    try:
        with configuration as llm:
            return run(options, llm, secret, resources=resources, observe=observe)
    finally:
        if options.run_id:
            # The stop request can arrive after the CLI returns. Reap adopted
            # descendants while the runner still owns them.
            try:
                stop_processes([], owner=os.getpid())
            except (OSError, RuntimeError) as error:
                try:
                    (options.logs / f".cleanup-failed-{options.run_id}").touch()
                finally:
                    raise SystemExit(os.EX_OSERR) from error


if __name__ == "__main__":
    raise SystemExit(main())
