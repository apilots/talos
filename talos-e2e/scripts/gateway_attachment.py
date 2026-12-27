"""Exercise installed CLI dispatch, local TLS identity and explicit Gateway isolation."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request

import yaml

from cli_gateway import fixture_login, running_host, running_product
from e2e_net import JsonFixtureHandler, create_test_server_certificate


env = dict(os.environ, TALOS_TUI_NO_BROWSER="1")
for name in ("TALOS_GATEWAY_URL", "TALOS_SYSTEM_TOKEN", "TALOS_DESKTOP_HOSTNAME"):
    env.pop(name, None)
home = Path(env["TALOS_HOME"])
cli = env["TALOS_E2E_CLI_BIN"]
cache = home / "auth/cloud-session.json"
records = home / "run/gateways"


def run(*args, code=0, stdin="", **overrides):
    result = subprocess.run([cli, *args], env=dict(env, **overrides), text=True,
                            capture_output=True, input=stdin, timeout=15)
    assert not stdin.strip() or stdin.strip() not in result.stdout + result.stderr
    assert result.returncode == code, (args, result.returncode, result.stderr)
    return result


def origin(path):
    return "https://127.0.0.1:" + str(json.loads(path.read_text())["port"])


def check_wrong_listener(desktop):
    """A reused port must fail TLS before any HTTP request reaches its new owner."""
    accepted = threading.Event()
    requests = []

    class Trap(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reject(self):
            requests.append(self.command)
            self.send_error(500)

        do_GET = do_POST = reject

    with tempfile.TemporaryDirectory(dir=home) as temporary:
        cert, key = Path(temporary) / "cert.pem", Path(temporary) / "key.pem"
        create_test_server_certificate(cert, key, "127.0.0.1", "IP:127.0.0.1")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)

        class TrapServer(ThreadingHTTPServer):
            def get_request(self):
                connection, address = super().get_request()
                accepted.set()
                connection.settimeout(5)
                try:
                    return context.wrap_socket(connection, server_side=True), address
                except OSError:
                    connection.close()
                    raise

        with TrapServer(("127.0.0.1", 0), Trap) as trap:
            thread = threading.Thread(target=trap.serve_forever, daemon=True)
            thread.start()
            original = desktop.read_bytes()
            try:
                record = json.loads(original)
                record["port"] = trap.server_port
                desktop.write_text(json.dumps(record))
                run("status", code=1, TALOS_GATEWAY_URL=origin(desktop))
                assert accepted.wait(2), "Wrong listener did not receive a TLS connection"
                assert not requests, "An HTTP request reached the wrong listener"
            finally:
                desktop.write_bytes(original)
                trap.shutdown()
                thread.join()


def check_remote_targets():
    """Exercise both real host routers with an isolated Connections endpoint."""
    token = json.loads(cache.read_text())["access_token"]
    calls = []

    class Connections(JsonFixtureHandler):
        def reply(self, data):
            self.send_json(200, dict(status="success", data=data))

        def read_request(self):
            # Desktop posts a fixed JSON body. Server streams it through its proxy.
            if "Content-Length" in self.headers:
                return json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            self.connection.settimeout(5)
            data = bytearray()
            while size := int(self.rfile.readline().split(b";", 1)[0], 16):
                data.extend(self.rfile.read(size))
                assert self.rfile.read(2) == b"\r\n"
            assert self.rfile.readline() == b"\r\n"
            return json.loads(data)

        def do_GET(self):
            if self.path != "/v1/computers/remote-a" or self.headers.get("Authorization") != "Bearer " + token:
                return self.send_error(404)
            self.reply(dict(nodeId="remote-a", displayName="Remote", mode="remote", status="enabled",
                            health="healthy", createdAt=1, updatedAt=1, ownerUserId="user-1", available=True))

        def do_POST(self):
            if self.path != "/v1/app/request" or self.headers.get("Authorization") != "Bearer " + token:
                return self.send_error(403)
            body = self.read_request()
            params = body["params"]
            calls.append((body["method"], self.headers.get("x-talos-computer"),
                          params.get("nodeId") or params.get("computerId")))
            self.reply(dict(plugins=[], warnings=[]) if body["method"] == "plugin/list" else dict(data=[]))

    with ThreadingHTTPServer(("127.0.0.1", 0), Connections) as endpoint:
        config = home / "conf/talos.yaml"
        original = config.read_bytes()
        settings = yaml.safe_load(original)
        settings["connections"] = dict(base_url=f"http://127.0.0.1:{endpoint.server_port}")
        config.write_text(yaml.safe_dump(settings, sort_keys=False))
        thread = threading.Thread(target=endpoint.serve_forever, daemon=True)
        thread.start()
        try:
            with running_host(env):
                run("plugin", "list", "--node", "remote-a")
                run("automation", "jobs", "--computer", "remote-a", "list")
                run("status")
            check_server()
            assert calls == [("plugin/list", "remote-a", "remote-a"),
                             ("builtinJob/list", "remote-a", "remote-a"),
                             ("plugin/list", "remote-a", "remote-a")], calls
        finally:
            config.write_bytes(original)
            endpoint.shutdown()
            thread.join()
    print("CASE remote_targets PASS personal server typed_scope")


def check_personal():
    with running_host(env):
        desktop = next(records.glob("*.json"))
        url = origin(desktop)
        assert "Active sessions: 0" in run("status").stdout
        run("status", TALOS_GATEWAY_URL=url, HTTPS_PROXY="http://127.0.0.1:1", NO_PROXY="")
        run("status", code=1, TALOS_GATEWAY_URL=url, TALOS_SYSTEM_TOKEN="fixture-system")
        run("status", code=1, TALOS_SYSTEM_TOKEN="fixture-system")
        saved = cache.read_bytes()
        try:
            for patch in ({"expires_at_ms": 1}, {"cloud_api_base_url": "https://wrong.invalid"},
                          {"access_token": "revoked"}, {"user": dict(json.loads(saved)["user"], user_id="other")}):
                cache.write_text(json.dumps(dict(json.loads(saved), **patch)))
                run("status", code=1)
            cache.unlink()
            run("status", code=1)
        finally:
            cache.write_bytes(saved)
            cache.chmod(0o600)
        with running_product(env, [cli, "tui"], terminal=True) as tui:
            assert "Multiple local" in run("status", code=1).stderr
            run("status", TALOS_GATEWAY_URL=origin(tui))
            run("status", TALOS_GATEWAY_URL=url)
            # Model a reused port. A genuine second host in this very same profile
            # could accept the token if the SDK didn't authenticate the peer first.
            original = desktop.read_bytes()
            try:
                other = json.loads(tui.read_text())
                desktop.write_text(json.dumps(dict(json.loads(original), certificate=other["certificate"])))
                run("status", code=1, TALOS_GATEWAY_URL=url)
            finally:
                desktop.write_bytes(original)
            check_wrong_listener(desktop)
        run("status")
    run("status", code=1, TALOS_GATEWAY_URL=url)
    print("CASE personal_gateway PASS desktop tui ambiguous stale pin cache proxy")


def check_redirect():
    calls = []

    class Redirect(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            calls.append((self.path, self.headers.get("Authorization") == "Bearer explicit"))
            self.send_response(307)
            self.send_header("Location", "/redirected")
            self.end_headers()

    with ThreadingHTTPServer(("127.0.0.1", 0), Redirect) as trap:
        thread = threading.Thread(target=trap.serve_forever, daemon=True)
        thread.start()
        try:
            run("--gateway", f"http://127.0.0.1:{trap.server_port}", "--token-stdin",
                "status", stdin="explicit", code=1)
            assert calls == [("/v1/app/request", True)]
        finally:
            trap.shutdown()
            thread.join()


def check_server():
    config = home / "conf/talos.yaml"
    settings = yaml.safe_load(config.read_text())
    with socket.socket() as port:
        port.bind(("127.0.0.1", 0))
        public = port.getsockname()[1]
    settings["gateway"].update(host="127.0.0.1", port=public)
    config.write_text(yaml.safe_dump(settings, sort_keys=False))
    with running_product(env, [env["TALOS_E2E_SERVER_BIN"]]) as server:
        health = f"http://127.0.0.1:{public}/health"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        deadline = time.monotonic() + 20
        while True:
            try:
                with opener.open(health, timeout=1) as response:
                    if response.status == 200:
                        break
            except (OSError, urllib.error.URLError):
                pass
            assert time.monotonic() < deadline, "Server HTTP health did not become ready"
            time.sleep(.1)
        run("status")
        run("status", code=1, TALOS_GATEWAY_URL=origin(server))
        target = ("--gateway", f"http://127.0.0.1:{public}", "--token-stdin", "status")
        run(*target, stdin=json.loads(cache.read_text())["access_token"] + "\n",
            TALOS_GATEWAY_URL="invalid", TALOS_SYSTEM_TOKEN="unrelated")
        run(*target[:-1], "plugin", "list", "--node", "remote-a",
            stdin=json.loads(cache.read_text())["access_token"] + "\n")
        run(*target, code=1, stdin="unrecognized-token")
        run(*target, code=1)
    print("CASE server_gateway PASS discovery explicit stdin precedence")


def main():
    absent = home / "absent"
    for args in [("--help",), ("--version",), ("session", "--help"), ("plugin", "mcp", "--help"),
                 ("automation", "jobs", "--help"), ("exec", "--help"), ("loop", "--help"), ("goal", "--help")]:
        assert run(*args, TALOS_HOME=str(absent)).stdout
    run("--gateway", "http://example.org", "--token-stdin", "status", code=2, TALOS_HOME=str(absent))
    run("status", code=1, TALOS_HOME=str(absent))
    assert not absent.exists()
    with fixture_login(env):
        check_redirect()
        check_personal()
        check_remote_targets()


if __name__ == "__main__":
    main()
