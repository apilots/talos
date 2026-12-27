"""The before/after boundary used by every discovered scenario."""
import contextlib
import errno
import os
from pathlib import Path
import shutil
import signal
import socket as unix_socket
import subprocess
import sys
import time

from lifecycle import adopt_case_processes, cleanup, own_process, root, socket_directory
from result_report import write_json
from result_usage import collect_usage


def _sanitize_default_mock_env(env):
    for key in (
        "TALOS_HOME",
        "TALOS_CONFIG",
        "TALOS_E2E_MOCK_LLM_URL",
        "TALOS_E2E_PREFERRED_MODELS",
        "TALOS_TEST_CONFIG_TEMPLATE",
        "TALOS_TEST_ENV_TEMPLATE",
        "TALOS_TEST_INNER_MODEL_PROVIDER",
        "TALOS_TEST_INNER_MODEL_ID",
    ):
        env.pop(key, None)
    for key in [k for k in env if k.startswith(("TALOS_LLM_", "TALOS_WEB_SEARCH_"))]:
        env.pop(key, None)


class CaseInterrupted(Exception):
    """Keep cancellation distinct from recoverable filesystem errors."""


def run(script, result_file=None):
    started = time.monotonic()
    case = os.environ['TALOS_E2E_CASE_ID']
    if Path(case).is_absolute() or '..' in Path(case).parts or not Path(case).parts:
        raise ValueError('Case ID must be a relative catalog path')
    directory = root() / 'cases' / case
    directory.mkdir(parents=True, exist_ok=False)
    temporary = socket_directory()
    (directory / 'tmp').symlink_to(temporary, target_is_directory=True)
    env = dict(os.environ, TALOS_E2E_TMP_ROOT=str(directory), TMPDIR=str(temporary) + '/',
               TMP=str(temporary), TEMP=str(temporary), TALOS_E2E_NATIVE_ROOT=str(directory / "native"), TMUX_TMPDIR=str(temporary))
    env.pop("TMUX", None)
    run_model_mode = env.get("TALOS_E2E_MODEL_MODE") or "mock"
    case_model_mode = env.get("TALOS_E2E_CASE_MODEL_MODE", "")
    case_execution_type = env.get("TALOS_E2E_CASE_EXECUTION_TYPE", "")
    if run_model_mode != "live" or case_execution_type == "fixture-only":
        _sanitize_default_mock_env(env)
    if run_model_mode == "live" or env.get("TALOS_E2E_CONTRACT_AUTH") != "1":
        env.pop("TALOS_E2E_CONTRACT_AUTH", None)
    if run_model_mode == "live":
        env.pop("TALOS_E2E_MOCK_LLM_URL", None)
    if case_model_mode != "mock":
        env.pop("TALOS_E2E_CASE_MODEL_MODE", None)
    os.environ.update(TALOS_E2E_TMP_ROOT=str(directory))
    interrupted_signal = None
    registering_child = False

    def on_signal(signum, _frame):
        nonlocal interrupted_signal
        if interrupted_signal is not None:
            return
        interrupted_signal = signum
        # Keep the handler installed so a newly spawned shell inherits no SIG_IGN.
        if not registering_child:
            raise CaseInterrupted(signum)

    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, on_signal)
    status = 1
    child = None
    cancelled = False
    mock_errors = []
    verify_mock = None
    try:
        if case_model_mode == "mock":
            from mock_handlers import create_handler
            from mockllm import MockLlmServer

            handler, verify_mock = create_handler(case)
            fixture_cm = MockLlmServer(handler)
        else:
            fixture_cm = contextlib.nullcontext(None)

        with fixture_cm as server:
            if server is not None:
                env["TALOS_E2E_MOCK_LLM_URL"] = server.url
            # Finish recording the detached group before handling a pending signal.
            registering_child = True
            try:
                child = own_process(subprocess.Popen(
                    ['bash', script], env=env, cwd=directory, start_new_session=True))
            finally:
                registering_child = False
            if interrupted_signal is not None:
                raise CaseInterrupted(interrupted_signal)
            status = child.wait()
        if verify_mock is not None:
            mock_errors.extend(verify_mock())
    except Exception as error:
        if interrupted_signal is None:
            if case_model_mode != "mock":
                raise
            if isinstance(error, AssertionError):
                mock_errors.append(f"Mock LLM handler assertion failed: {error}")
            else:
                mock_errors.append(f"Mock LLM fixture error: {type(error).__name__}")
            status = status or 1
    finally:
        # Ignore further signals while the bounded cleanup retires this case.
        for sig in (signal.SIGINT, signal.SIGTERM):
            signal.signal(sig, signal.SIG_IGN)
        seconds = round(time.monotonic() - started, 3)
        usage, coverage = [], ""
        if result_file:
            try:
                usage, coverage = collect_usage(directory, temporary)
            except OSError:
                coverage = "N/A（无法读取场景用量）"
        errors = list(mock_errors)
        for socket in temporary.glob('tmux-*/default'):
            if socket.is_socket():
                try:
                    subprocess.run(['tmux', '-S', str(socket), 'kill-server'], capture_output=True,
                                   check=True, timeout=10)
                except subprocess.CalledProcessError as error:
                    # tmux exits on /quit but may leave its UNIX socket behind.
                    # Accept only a confirmed absent listener; a live server or an
                    # inaccessible socket still makes cleanup fail.
                    try:
                        with unix_socket.socket(unix_socket.AF_UNIX) as probe:
                            probe.settimeout(1)
                            probe.connect(str(socket))
                    except OSError as probe_error:
                        if probe_error.errno not in (errno.ENOENT, errno.ECONNREFUSED):
                            errors.append(f'Private tmux socket probe failed: {probe_error}')
                    else:
                        errors.append(f'Private tmux server cleanup failed: {error}')
                except (OSError, subprocess.SubprocessError) as error:
                    errors.append(f'Private tmux server cleanup failed: {error}')
        try:
            adopt_case_processes(directory)
            adopt_case_processes(temporary)
        except (OSError, subprocess.SubprocessError) as error:
            errors.append(f'Case process discovery failed: {error}')
        errors.extend(cleanup(case))
        if child is not None:
            try:
                child.wait(timeout=1)
            except subprocess.TimeoutExpired:
                errors.append('Case process did not terminate')
        if not errors:
            try:
                shutil.rmtree(directory)
            except OSError as error:
                errors.append(str(error))
        for error in errors:
            print(error, file=sys.stderr)
        if interrupted_signal is not None:
            cancelled = True
            status = 128 + interrupted_signal
        elif errors and status == 0:
            status = 1
        if result_file:
            outcome = "CANCELLED" if cancelled else "PASS" if status == 0 else "FAIL"
            payload = {"status": outcome, "exit_code": status,
                       "seconds": seconds,
                       "usage": usage, "coverage": coverage}
            if case_execution_type:
                payload["model_execution"] = case_execution_type
            write_json(result_file, payload)
    return status if status >= 0 else 128 - status


if __name__ == '__main__':
    sys.exit(run(sys.argv[1], Path(sys.argv[2]) if len(sys.argv) > 2 else None))
