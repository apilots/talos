"""Run management commands against a real app-server in an isolated scenario home."""
import contextlib
import json
import os
import pty
from pathlib import Path
import secrets
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


@contextlib.contextmanager
def fixture_login(env, *, installed=False):
    home = Path(env["TALOS_HOME"]).resolve()
    config = Path(env.get("TALOS_CONFIG", home / "conf/talos.yaml")).resolve()
    cache = home / "auth/cloud-session.json"
    assert home != Path.home() / ".talos" and config.is_relative_to(home)
    assert not cache.exists(), "CLI fixture needs a fresh profile"
    # A previously enrolled Computer retains its local owner when disconnected.
    enrollment = home / ".computer-enrollment.json"
    assert not enrollment.exists()
    original = config.read_bytes()
    token = secrets.token_urlsafe(32)
    user = dict(user_id="user-1", email="fixture@example.invalid", username="fixture",
                role="user", type="free")

    class Login(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path != "/v1/me" or self.headers.get("Authorization") != "Bearer " + token:
                self.send_error(401)
                return
            self.send_payload(json.dumps(dict(user, status="active", email_verified=True,
                                              set_password_required=False, disabled=False, created_at_ms=1,
                                              updated_at_ms=1)).encode())

        def do_POST(self):
            if self.path != "/v1/auth/introspect":
                self.send_error(404)
                return
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            payload = json.dumps(dict(active=body.get("token") == token,
                                      user=dict(user, status="active"),
                                      capabilities=dict(is_admin=False, role="user",
                                                        scopes=["sessions:read", "sessions:write"]),
                                      entitlement=dict(can_use=True, plan="free", reason=None),
                                      expires_at_ms=None)).encode()
            self.send_payload(payload)

        def send_payload(self, payload):
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    with ThreadingHTTPServer(("127.0.0.1", 0), Login) as auth:
        origin = f"http://127.0.0.1:{auth.server_port}"
        cache.parent.mkdir(exist_ok=True)
        with cache.open("x") as stream:
            cache.chmod(0o600)
            json.dump(dict(schema_version=2, cloud_api_base_url=origin, access_token=token,
                           token_type="Bearer", expires_at_ms=None,
                           last_used_at_ms=int(time.time()*1000), user=user), stream)
        thread = threading.Thread(target=auth.serve_forever, daemon=True)
        thread.start()
        try:
            enrollment.write_text(json.dumps(dict(enrollment_pending=False, removed_owner=user["user_id"])))
            if installed:
                # Keep migrations and backups visible. The release runner has
                # only the Python standard library and the installer's scripts.
                subprocess.run(
                    ["bash", "-c", 'source "$1"; apply_test_config_overrides "$2"',
                     "tui-install", str(Path(__file__).with_name("common.sh")), str(config)],
                    env=dict(env, TALOS_TEST_CLOUD_API_BASE_URL=origin, TALOS_TEST_GATEWAY_AUTH="true"),
                    check=True,
                )
            else:
                import yaml
                settings = yaml.safe_load(original)
                settings["gateway"]["auth"] = True
                settings.setdefault("cloud", {})["api_base_url"] = origin
                config.write_text(yaml.safe_dump(settings, sort_keys=False))
            yield
        finally:
            auth.shutdown()
            thread.join()
            if not installed:
                config.write_bytes(original)
            cache.unlink(missing_ok=True)
            enrollment.unlink(missing_ok=True)


def registration(proc, records, previous):
    deadline = time.monotonic() + 40
    while True:
        new = set(records.glob("*.json")) - previous
        if new:
            return new.pop()
        assert proc.poll() is None, "host exited before registration"
        assert time.monotonic() < deadline, "missing host registration"
        time.sleep(.1)


def drain_terminal(master):
    try:
        while os.read(master, 65536):
            pass
    except OSError:
        # Linux PTYs report EIO when the last slave descriptor closes.
        pass


@contextlib.contextmanager
def running_product(env, command, *, terminal=False):
    records = Path(env["TALOS_HOME"]) / "run/gateways"
    previous = set(records.glob("*.json"))
    master, slave = pty.openpty()
    reader = None
    try:
        stream = slave if terminal else subprocess.DEVNULL
        proc = subprocess.Popen(command, stdin=stream, stdout=stream, stderr=stream,
                                env=dict(env, TERM="xterm-256color"), start_new_session=True)
        try:
            if terminal:
                os.close(slave)
                slave = None
                reader = threading.Thread(target=drain_terminal, args=(master,), daemon=True)
                reader.start()
            yield registration(proc, records, previous)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=20)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    finally:
        if slave is not None:
            os.close(slave)
        if reader is not None:
            reader.join(timeout=2)
        os.close(master)


@contextlib.contextmanager
def running_host(env):
    host = env.get("TALOS_E2E_APP_SERVER_BIN") or env.get("TALOS_APP_SERVER_BIN")
    if not host:
        host = Path(env["TALOS_E2E_CLI_BIN"]).with_name("app-server")
    records = Path(env["TALOS_HOME"]) / "run/gateways"
    existing = set(records.glob("*.json"))
    proc = subprocess.Popen([host, "--desktop-host"], env=dict(env, TALOS_DESKTOP_HOSTNAME="cli-fixture"),
                            stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
    try:
        registration(proc, records, existing)
        yield proc
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            proc.terminate()
            proc.wait(timeout=10)


if __name__ == "__main__":
    if sys.argv[1] == "--installed-status":
        binary = sys.argv[2]
        with fixture_login(os.environ, installed=True), running_product(
                os.environ, [binary, "tui"], terminal=True):
            sys.exit(subprocess.call([binary, "status"], timeout=30))
    with fixture_login(os.environ), running_host(os.environ):
        sys.exit(subprocess.call(sys.argv[1:]))
