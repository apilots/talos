"""Shared networking, HTTP, polling, and mock server helpers for Talos E2E Python fixtures."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import threading
import time
from typing import Any
import urllib.error
import urllib.request

from signed_computer import (ResolveFailed, signed_computer_headers, register_connections_origin,
                             is_connections_origin, forget_connections_enrollments)


# Never prompt for the developer's macOS keychain in a disposable browser home.
MACOS_BROWSER_FLAGS = ("--use-mock-keychain", "--password-store=basic") if sys.platform == "darwin" else ()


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
    extra_headers: dict[str, str] | None = None,
) -> tuple[int, Any]:
    """Perform a proxy-bypassed JSON HTTP request and return `(status, parsed_body)`."""
    headers: dict[str, str] = {}
    data = None if body is None else json.dumps(body).encode()
    method = method or ("POST" if data is not None else "GET")
    if body is not None:
        headers["Content-Type"] = "application/json"
    if computer_id and token and is_connections_origin(url):
        try:
            headers.update(signed_computer_headers(url, token, computer_id, method=method,
                body=data or b"", content_type=headers.get("Content-Type", ""), cafile=cafile))
        except ResolveFailed as error:
            return error.status, error.payload
    elif computer_id:
        headers["x-talos-computer"] = computer_id
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if extra_headers:
        headers.update(extra_headers)
    return _json_request(url, data, headers, method, timeout, cafile)


def _json_request(url: str, data: bytes | None, headers: dict[str, str], method: str,
                  timeout: float, cafile: str | None) -> tuple[int, Any]:
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    handlers: list[urllib.request.BaseHandler] = [urllib.request.ProxyHandler({})]
    if cafile:
        handlers.append(urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=cafile)))
    try:
        response = urllib.request.build_opener(*handlers).open(request, timeout=timeout)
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


def connection_post(
    url: str,
    node_id: str,
    token: str,
    body: Any = None,
    *,
    timeout: float = 20.0,
    cafile: str | None = None,
) -> tuple[int, Any]:
    """Send an authenticated `POST` to a `talos-connections` node-control route."""
    return http_json_response(
        url,
        body=body,
        token=token,
        timeout=timeout,
        method="POST",
        cafile=cafile,
        extra_headers={"x-talos-node-id": node_id},
    )


class TlsTcpProxy:
    """Lightweight TLS-terminating TCP tunnel to a loopback HTTP/WS upstream."""

    def __init__(self, cert: Path, key: Path, target_port: int, *, host: str = "0.0.0.0", port: int = 0):
        self._context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self._context.load_cert_chain(certfile=str(cert), keyfile=str(key))
        self._target_port = target_port
        self._stop = threading.Event()
        self._listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._listener.bind((host, port))
        self._listener.listen(64)
        self._listener.settimeout(0.25)
        self.port = self._listener.getsockname()[1]
        self._sockets: set[socket.socket] = set()
        self._lock = threading.Lock()
        self._thread = threading.Thread(target=self._accept_loop, daemon=True)
        self._thread.start()

    def _track(self, sock: socket.socket) -> None:
        with self._lock:
            self._sockets.add(sock)

    def _untrack(self, sock: socket.socket) -> None:
        with self._lock:
            self._sockets.discard(sock)
        try:
            sock.close()
        except OSError:
            pass

    @staticmethod
    def _forward(src: socket.socket, dst: socket.socket) -> None:
        try:
            while True:
                chunk = src.recv(65536)
                if not chunk:
                    break
                dst.sendall(chunk)
        except OSError:
            pass
        finally:
            try:
                dst.shutdown(socket.SHUT_WR)
            except OSError:
                pass

    def _handle_client(self, raw_client: socket.socket) -> None:
        tls_client: socket.socket | None = None
        upstream: socket.socket | None = None
        try:
            raw_client.settimeout(10.0)
            tls_client = self._context.wrap_socket(raw_client, server_side=True)
            tls_client.settimeout(None)
            upstream = socket.create_connection(("127.0.0.1", self._target_port), timeout=10.0)
            upstream.settimeout(None)
            self._track(tls_client)
            self._track(upstream)
            t1 = threading.Thread(target=self._forward, args=(tls_client, upstream), daemon=True)
            t2 = threading.Thread(target=self._forward, args=(upstream, tls_client), daemon=True)
            t1.start()
            t2.start()
            t1.join()
            t2.join()
        except OSError:
            pass
        finally:
            if tls_client is not None:
                self._untrack(tls_client)
            else:
                self._untrack(raw_client)
            if upstream is not None:
                self._untrack(upstream)

    def _accept_loop(self) -> None:
        while not self._stop.is_set():
            try:
                client, _ = self._listener.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            threading.Thread(target=self._handle_client, args=(client,), daemon=True).start()

    def close(self) -> None:
        self._stop.set()
        try:
            self._listener.close()
        except OSError:
            pass
        with self._lock:
            sockets = list(self._sockets)
            self._sockets.clear()
        for sock in sockets:
            try:
                sock.close()
            except OSError:
                pass
        self._thread.join(timeout=3)


def write_ingress_caddyfile(
    directory: Path,
    ingress: str,
    web_upstream: str,
    rpc_port: int | None = None,
    cert: Path | None = None,
    key: Path | None = None,
    *,
    bind_loopback: bool = False,
) -> Path:
    """Write a local TLS Caddyfile fronting `talos-connections` HTTP and Relay routes."""
    del rpc_port
    assert cert is not None and key is not None, "TLS cert and key are required"
    bind_line = "    bind 127.0.0.1\n" if bind_loopback else ""
    caddyfile = directory / "Caddyfile"
    caddyfile.write_text(f"""{{
    admin off
    auto_https off
}}
{ingress} {{
{bind_line}    tls {cert} {key}
    reverse_proxy {web_upstream} {{
        flush_interval -1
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


def multipart_body(parts: list[tuple[str, str | None, str, bytes]]) -> tuple[bytes, str]:
    """Encode multipart bytes once so the signature covers the transmitted boundary."""
    import uuid
    boundary = "talos-e2e-" + uuid.uuid4().hex
    chunks = []
    for name, filename, mime, content in parts:
        disposition = f'Content-Disposition: form-data; name="{name}"'
        if filename is not None:
            disposition += f'; filename="{filename}"'
        chunks.append(f"--{boundary}\r\n{disposition}\r\nContent-Type: {mime}\r\n\r\n".encode())
        chunks.extend([content, b"\r\n"])
    chunks.append(f"--{boundary}--\r\n".encode())
    return b"".join(chunks), f"multipart/form-data; boundary={boundary}"


def signed_raw_response(url: str, token: str, computer_id: str, *, method: str = "GET",
                        body: bytes = b"", content_type: str = "", timeout: float = 30,
                        cafile: str | None = None) -> tuple[int, Any]:
    """Send exact signed bytes for multipart and other non-JSON E2E requests."""
    try:
        headers = signed_computer_headers(url, token, computer_id, method=method, body=body,
                                          content_type=content_type, cafile=cafile)
    except ResolveFailed as error:
        return error.status, error.payload
    if content_type:
        headers["Content-Type"] = content_type
    return _json_request(url, body if method != "GET" else None, headers, method, timeout, cafile)
