"""Shared networking, HTTP, polling, and mock server helpers for Talos E2E Python fixtures."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import threading
import time
from typing import Any
import urllib.error
import urllib.request


def allocate_ephemeral_port() -> int:
    """Bind an ephemeral loopback socket and return its free TCP port."""
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def create_test_server_certificate(
    cert: Path, key: Path, host: str, subject_alt_names: str, *, timeout: float | None = None,
) -> None:
    """Generate the one-day self-signed TLS certificate used by local Server fixtures."""
    subprocess.run([
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        "-subj", f"/CN={host}", "-addext", f"subjectAltName={subject_alt_names}",
        "-addext", "basicConstraints=critical,CA:FALSE",
        "-addext", "keyUsage=critical,digitalSignature,keyEncipherment",
        "-addext", "extendedKeyUsage=serverAuth", "-keyout", str(key), "-out", str(cert),
    ], check=True, capture_output=True, timeout=timeout)


def http_json_response(
    url: str,
    body: Any = None,
    token: str | None = None,
    timeout: float = 30.0,
    *,
    method: str | None = None,
    cafile: str | None = None,
    computer_id: str | None = None,
) -> tuple[int, Any]:
    """Perform a proxy-bypassed JSON HTTP request and return `(status, parsed_body)`."""
    headers = {"Content-Type": "application/json"}
    if computer_id:
        headers["x-talos-computer"] = computer_id
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    handlers: list[urllib.request.BaseHandler] = [urllib.request.ProxyHandler({})]
    if cafile:
        handlers.append(urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=cafile)))
    opener = urllib.request.build_opener(*handlers)
    try:
        response = opener.open(request, timeout=timeout)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        return response.status, json.load(response)


def wait_for(
    probe: Any,
    description: str,
    seconds: float = 40.0,
    interval: float = 0.25,
    error_types: tuple[type[BaseException], ...] = (OSError, ValueError),
    *,
    include_last_error: bool = False,
) -> Any:
    """Poll `probe()` until truthy or raise AssertionError on timeout."""
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            result = probe()
            if result:
                return result
        except error_types as error:
            last_error = type(error).__name__
        time.sleep(interval)
    if include_last_error:
        raise AssertionError(f"{description} timed out; last transport error={last_error}")
    raise AssertionError(f"Timed out waiting for {description}")


class JsonFixtureHandler(BaseHTTPRequestHandler):
    """Quiet HTTP handler base with a shared JSON reply helper."""

    def log_message(self, *_args: Any) -> None:
        pass

    def send_bytes(
        self,
        status: int,
        body: bytes,
        content_type: str | None = None,
        *,
        headers: dict[str, str] | None = None,
    ) -> None:
        self.send_response(status)
        if content_type:
            self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        if headers:
            for key, value in headers.items():
                self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)

    def send_json(
        self,
        status: int,
        payload: Any,
        *,
        headers: dict[str, str] | None = None,
    ) -> None:
        self.send_bytes(
            status,
            json.dumps(payload).encode(),
            "application/json",
            headers=headers,
        )


def start_http_server(
    handler_cls: type[BaseHTTPRequestHandler],
    host: str = "127.0.0.1",
    port: int = 0,
) -> tuple[ThreadingHTTPServer, threading.Thread, int]:
    """Start a daemon `ThreadingHTTPServer` and return `(server, thread, bound_port)`."""
    server = ThreadingHTTPServer((host, port), handler_cls)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread, server.server_address[1]


def require(condition: Any, reason: str) -> None:
    """Assert `condition` is truthy or raise AssertionError(reason)."""
    if not condition:
        raise AssertionError(reason)


def api_data(response: dict[str, Any], prefix: str = "HTTP API failed", *, use_error_field: bool = False) -> Any:
    """Unwrap an ApiResponse success envelope or raise AssertionError."""
    detail = response.get("error") if use_error_field else response
    require(response.get("status") == "success", f"{prefix}: {detail}")
    return response["data"]


def write_ingress_caddyfile(
    directory: Path,
    ingress: str,
    web_upstream: str,
    rpc_port: int,
    cert: Path,
    key: Path,
    *,
    bind_loopback: bool = False,
) -> Path:
    """Write a local TLS Caddyfile fronting HTTP, gRPC, and worker proxy routes."""
    bind_line = "    bind 127.0.0.1\n" if bind_loopback else ""
    caddyfile = directory / "Caddyfile"
    caddyfile.write_text(f"""{{
    admin off
    auto_https off
}}
{ingress} {{
{bind_line}    tls {cert} {key}
    @grpc path /talos.agent.v1.*
    handle @grpc {{
        reverse_proxy https://127.0.0.1:{rpc_port} {{
            transport http {{
                tls_trusted_ca_certs {cert}
            }}
        }}
    }}
    @worker path /talos/worker/*
    handle @worker {{
        reverse_proxy https://127.0.0.1:{rpc_port} {{
            flush_interval -1
            transport http {{
                versions 1.1
                tls_trusted_ca_certs {cert}
            }}
        }}
    }}
    handle {{
        reverse_proxy {web_upstream}
    }}
}}
""")
    return caddyfile


def caddy_env(directory: Path) -> dict[str, str]:
    """Return environment overrides isolating Caddy XDG state under `directory`."""
    return dict(
        os.environ,
        XDG_CONFIG_HOME=str(directory / "caddy-config"),
        XDG_DATA_HOME=str(directory / "caddy-data"),
    )


def wait_for_http_health(
    url: str,
    timeout: float = 40.0,
    interval: float = 0.1,
    description: str | None = None,
    *,
    process: subprocess.Popen | None = None,
    request_timeout: float = 2.0,
) -> None:
    """Poll an HTTP URL until it returns a 2xx status or raise TimeoutError."""
    deadline = time.monotonic() + timeout
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    while time.monotonic() < deadline:
        try:
            with opener.open(url, timeout=request_timeout) as response:
                if 200 <= response.status < 300:
                    return
        except OSError:
            pass
        if process is not None and process.poll() is not None:
            raise AssertionError("Server exited; inspect server.log")
        time.sleep(interval)
    target = description or url
    raise TimeoutError(f"{target} health check timed out after {timeout}s")
