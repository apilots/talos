"""Stdlib-only Python client for the shared Rust `mockllm --stdio` server."""

from __future__ import annotations

from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from typing import Callable, Iterator, Optional
from urllib.parse import urlsplit

_SAFE_ASSERTION_REPLY = json.dumps(
    {"status": 400, "json": {"error": {"type": "fixture_assertion", "message": "fixture assertion failed"}}},
    separators=(",", ":"),
)
_SAFE_ERROR_REPLY = json.dumps(
    {"status": 500, "json": {"error": {"type": "mock_handler_error", "message": "mock handler failed"}}},
    separators=(",", ":"),
)


def _exe_name() -> str:
    return "mockllm.exe" if os.name == "nt" else "mockllm"


def _is_linux_elf(path: Path) -> bool:
    if not path.is_file() or not os.access(path, os.X_OK):
        return False
    try:
        with path.open("rb") as handle:
            return handle.read(4) == b"\x7fELF"
    except OSError:
        return False


def _talos_rs_dir() -> Path:
    parents = Path(__file__).resolve().parents
    if len(parents) <= 5:
        raise RuntimeError(
            "TALOS_E2E_MOCKLLM_BIN is not set and mockllm.py is outside a repository checkout"
        )
    talos_rs = parents[5]
    if not (talos_rs / "Cargo.toml").is_file():
        raise FileNotFoundError(f"talos-rs Cargo.toml not found at {talos_rs}")
    return talos_rs


def resolve_mockllm_bin(binary: Optional[str | os.PathLike[str]] = None) -> Path:
    """Resolve `mockllm` via explicit arg, env override, sibling binary, or Cargo fallback."""
    if binary is not None:
        return Path(binary)
    override = os.environ.get("TALOS_E2E_MOCKLLM_BIN")
    if override:
        return Path(override)
    sibling = Path(__file__).resolve().with_name(_exe_name())
    if sibling.is_file() and os.access(sibling, os.X_OK):
        return sibling
    talos_rs = _talos_rs_dir()
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "talos-llm-mock", "--bin", "mockllm"],
        cwd=talos_rs,
        check=True,
    )
    raw_target = os.environ.get("CARGO_TARGET_DIR")
    target_dir = (talos_rs / raw_target) if raw_target else (talos_rs / "target")
    built = target_dir / "debug" / _exe_name()
    if not built.is_file():
        raise FileNotFoundError(f"mockllm binary not found after cargo build: {built}")
    return built


@contextmanager
def linux_mockllm_bin(repo_root: Optional[str | os.PathLike[str]] = None) -> Iterator[Path]:
    """Yield a Linux ELF `mockllm` executable via override, sibling, or Docker BuildKit."""
    override = os.environ.get("TALOS_E2E_MOCKLLM_BIN")
    if override:
        candidate = Path(override).resolve(strict=True)
        if _is_linux_elf(candidate):
            yield candidate
            return
    sibling = Path(__file__).resolve().with_name("mockllm")
    if _is_linux_elf(sibling):
        yield sibling.resolve(strict=True)
        return
    if repo_root is not None:
        root = Path(repo_root).resolve()
    else:
        parents = Path(__file__).resolve().parents
        if len(parents) <= 6:
            raise RuntimeError("Linux ELF mockllm not found via TALOS_E2E_MOCKLLM_BIN or sibling path")
        root = parents[6]
    dockerfile = root / "talos-bench/runtime/build.Dockerfile"
    if not dockerfile.is_file():
        raise FileNotFoundError(f"build.Dockerfile not found at {dockerfile}")
    native_platform = subprocess.check_output(
        ["docker", "version", "--format", "{{.Server.Os}}/{{.Server.Arch}}"],
        text=True,
    ).strip()
    if native_platform not in ("linux/arm64", "linux/amd64"):
        raise RuntimeError(f"Unsupported Docker platform: {native_platform}")
    requested_platform = os.environ.get("TALOS_BENCH_PLATFORM", native_platform)
    if requested_platform != native_platform:
        raise RuntimeError(f"TALOS_BENCH_PLATFORM must match native Docker platform ({native_platform})")
    with tempfile.TemporaryDirectory(prefix="talos-mockllm-linux-") as directory:
        subprocess.run(
            [
                "docker", "buildx", "build",
                "--platform", native_platform,
                "--target", "mockllm",
                "-f", str(dockerfile),
                "--output", f"type=local,dest={directory}",
                str(root),
            ],
            check=True,
        )
        built = Path(directory) / "mockllm"
        if not _is_linux_elf(built):
            raise RuntimeError(f"Docker build did not produce a Linux ELF mockllm at {built}")
        yield built


def _validate_port(port: Optional[int]) -> Optional[int]:
    if port is None:
        return None
    if isinstance(port, bool) or not isinstance(port, int) or not (0 <= port <= 65535):
        raise ValueError(f"invalid port: {port!r}")
    return port


def _parse_server_url(
    line: str, expected_host: str, requested_port: Optional[int]
) -> tuple[str, int]:
    parsed = urlsplit(line)
    if (
        parsed.scheme != "http"
        or parsed.username is not None
        or parsed.password is not None
        or parsed.hostname != expected_host
        or parsed.path not in ("", "/")
    ):
        raise RuntimeError(f"mockllm printed unexpected URL {line!r} (expected host {expected_host!r})")
    try:
        port = parsed.port
    except ValueError as exc:
        raise RuntimeError(f"mockllm printed invalid URL port: {line!r}") from exc
    if port is None or not (1 <= port <= 65535):
        raise RuntimeError(f"mockllm printed invalid URL port: {line!r}")
    if requested_port not in (None, 0) and port != requested_port:
        raise RuntimeError(f"mockllm bound port {port}, expected {requested_port}")
    return line, port


def _cleanup_process(
    proc: subprocess.Popen[str], thread: Optional[threading.Thread] = None
) -> Optional[int]:
    if proc.stdin is not None and not proc.stdin.closed:
        try:
            proc.stdin.close()
        except OSError:
            pass
    try:
        code = proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.terminate()
        try:
            code = proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            code = proc.wait(timeout=5)
    if thread is not None:
        thread.join(timeout=5)
    if proc.stdout is not None and not proc.stdout.closed:
        try:
            proc.stdout.close()
        except OSError:
            pass
    return code


class MockLlmServer:
    """Context manager driving `mockllm --stdio [PORT] [--bind <ip>]` over JSON lines."""

    def __init__(
        self,
        handler: Callable[[dict], dict],
        *,
        port: Optional[int] = None,
        bind: Optional[str] = None,
        binary: Optional[str | os.PathLike[str]] = None,
    ) -> None:
        self._handler = handler
        self._requested_port = _validate_port(port)
        if bind is not None and (not isinstance(bind, str) or not bind.strip()):
            raise ValueError(f"invalid bind address: {bind!r}")
        self._bind = bind
        self._binary = binary
        self._proc: Optional[subprocess.Popen[str]] = None
        self._thread: Optional[threading.Thread] = None
        self._closing = False
        self.url: str = ""
        self.port: int = 0
        self.errors: list[Exception] = []

    def start(self) -> MockLlmServer:
        bin_path = resolve_mockllm_bin(self._binary)
        cmd = [str(bin_path), "--stdio"]
        if self._requested_port is not None:
            cmd.append(str(self._requested_port))
        if self._bind is not None:
            cmd.extend(["--bind", self._bind])
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )
        assert proc.stdin is not None and proc.stdout is not None
        expected_host = self._bind or "127.0.0.1"
        try:
            first_line = proc.stdout.readline().strip()
            if not first_line:
                raise RuntimeError("mockllm exited before printing URL")
            url, port = _parse_server_url(first_line, expected_host, self._requested_port)
        except BaseException:
            _cleanup_process(proc)
            raise
        self._closing = False
        self._proc = proc
        self.url = url
        self.port = port
        self._thread = threading.Thread(target=self._serve_loop, args=(proc,), daemon=True)
        self._thread.start()
        return self

    def _serve_loop(self, proc: subprocess.Popen[str]) -> None:
        assert proc.stdin is not None and proc.stdout is not None
        for raw_line in proc.stdout:
            line = raw_line.strip()
            if not line:
                continue
            try:
                request = json.loads(line)
                reply = self._handler(request)
                if not isinstance(reply, dict):
                    raise TypeError(f"mock handler must return a dict, got {type(reply).__name__}")
                encoded = json.dumps(reply, separators=(",", ":"))
            except AssertionError as exc:
                self.errors.append(exc)
                tb = exc.__traceback__
                while tb is not None and tb.tb_next is not None:
                    tb = tb.tb_next
                if tb is not None:
                    location = f"{Path(tb.tb_frame.f_code.co_filename).name}:{tb.tb_lineno}"
                    print(f"mockllm fixture assertion failed ({location})", file=sys.stderr, flush=True)
                else:
                    print("mockllm fixture assertion failed", file=sys.stderr, flush=True)
                encoded = _SAFE_ASSERTION_REPLY
            except Exception as exc:
                self.errors.append(exc)
                encoded = _SAFE_ERROR_REPLY
            try:
                proc.stdin.write(encoded + "\n")
                proc.stdin.flush()
            except (BrokenPipeError, OSError, ValueError) as exc:
                if not self._closing:
                    self.errors.append(RuntimeError(f"mockllm stdin pipe closed unexpectedly: {exc}"))
                break

    def close(self, *, raise_errors: Optional[bool] = None) -> None:
        if raise_errors is None:
            raise_errors = sys.exc_info()[0] is None
        proc = self._proc
        thread = self._thread
        if proc is not None:
            self._closing = True
            self._proc = None
            self._thread = None
            code = _cleanup_process(proc, thread)
            if code not in (0, None):
                self.errors.append(RuntimeError(f"mockllm exited with status {code}"))
        if raise_errors and self.errors:
            raise self.errors[0]

    def __enter__(self) -> MockLlmServer:
        return self.start()

    def __exit__(self, exc_type: object, _exc: object, _tb: object) -> None:
        self.close(raise_errors=exc_type is None)
