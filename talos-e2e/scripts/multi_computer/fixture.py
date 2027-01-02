"""Real talos-connections + multi-computer talos-server fixture over HTTP/WSS Relay."""

from copy import deepcopy
import base64
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

import yaml

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "talos-e2e/scripts"))
from e2e_net import (
    TlsTcpProxy,
    allocate_ephemeral_port,
    api_data,
    caddy_env,
    create_test_server_certificate,
    http_json_response,
    signed_computer_headers,
    register_connections_origin,
    forget_connections_enrollments,
    require as net_require,
    wait_for as net_wait_for,
    write_ingress_caddyfile,
)
from lifecycle import stop_processes
from connections_fixture import write_connections_config, registration

REPORT = Path(os.environ["TALOS_SCENARIO_REPORT_DIR"])


def _isolate_model_env():
    if os.environ.get("TALOS_E2E_CASE_EXECUTION_TYPE") == "fixture-only":
        return True
    return (os.environ.get("TALOS_E2E_MODEL_MODE") or "mock") != "live"


def require(condition, message):
    net_require(condition, message)


def require_loopback_listeners(pid, message="Registered Computer opened a non-loopback TCP listener"):
    listeners = subprocess.run(
        ["lsof", "-nP", "-a", "-p", str(pid), "-iTCP", "-sTCP:LISTEN", "-Fn"],
        capture_output=True,
        text=True,
    )
    if listeners.returncode == 1 and not listeners.stdout:
        return
    require(listeners.returncode == 0, f"Failed to inspect TCP listeners for pid {pid}: {listeners.stderr}")
    for line in listeners.stdout.splitlines():
        if not line.startswith("n"):
            continue
        addr = line[1:]
        host = addr.rsplit(":", 1)[0]
        require(host in ("127.0.0.1", "[::1]"), f"{message}: {addr}")


def wait_for(probe, description, seconds=40):
    return net_wait_for(
        probe,
        description,
        seconds=seconds,
        interval=0.25,
        error_types=(OSError,),
        include_last_error=True,
    )


def wait_for_enrolled_computer(read_local_id, description):
    def enrolled_id():
        node_id = read_local_id()
        return node_id if node_id and node_id != "local" else None

    node_id = wait_for(enrolled_id, description)
    require(str(uuid.UUID(node_id)) == node_id, f"{description} returned a non-canonical UUID")
    return node_id


def free_port():
    return allocate_ephemeral_port()


def http_status(url, body=None, token=None, timeout=30, *, method=None, computer_id=None):
    return http_json_response(
        url,
        body,
        token=token,
        timeout=timeout,
        method=method,
        computer_id=computer_id,
    )


def http(url, body=None, token=None, timeout=30, *, method=None, computer_id=None):
    return http_status(
        url,
        body,
        token=token,
        timeout=timeout,
        method=method,
        computer_id=computer_id,
    )[1]


def data(response):
    return api_data(response, "HTTP API failed")


def _resolve_binary(env_var, default_relpath):
    candidate = os.environ.get(env_var)
    if candidate:
        return str(candidate)
    return str(ROOT / default_relpath)


def _select_model(models):
    preferred = [
        item.strip()
        for item in os.environ.get("TALOS_E2E_PREFERRED_MODELS", "deepseek-flash").split(",")
        if item.strip()
    ]
    by_id = {item["id"]: item for item in models if isinstance(item, dict) and item.get("id")}
    for model_id in preferred:
        if model_id in by_id:
            return by_id[model_id]
    return models[0]


class _TlsIngressProxy:
    """Adapter presenting TlsTcpProxy with the Popen lifecycle interface used by Cluster."""

    args = ()

    def __init__(self, cert, key, target_port, *, host="127.0.0.1", port=0):
        self._proxy = TlsTcpProxy(cert, key, target_port, host=host, port=port)
        self._stopped = False

    def poll(self):
        return 0 if self._stopped else None

    def close(self):
        if not self._stopped:
            self._stopped = True
            self._proxy.close()


class Cluster:
    """Manage Cloud Auth, standalone talos-connections, and full talos-server nodes."""

    def __init__(
        self,
        dream_maintenance=False,
        node_transport="outbound",
        certificate_san="IP:127.0.0.1",
        node_names=("talos-a", "talos-b"),
        connections_allowed_origins=(),
        contract_auth=False,
    ):
        require(node_transport == "outbound", "Only outbound WSS Relay transport is supported")
        self.node_transport = node_transport
        self.dream_maintenance = dream_maintenance
        self.certificate_san = certificate_san
        self.node_names = tuple(node_names)
        self.connections_allowed_origins = list(connections_allowed_origins)
        self.contract_auth = bool(contract_auth)
        REPORT.mkdir(parents=True, exist_ok=True)
        temporary = Path(os.environ.get("TALOS_E2E_TMP_ROOT", ROOT / "talos-e2e/.tmp"))
        temporary.mkdir(parents=True, exist_ok=True)
        self.root = Path(tempfile.mkdtemp(prefix="multi-computer-", dir=temporary))
        self.processes = []
        self.nodes = {}
        self.users = {}
        self.connections_port = free_port()
        self.tls_port = free_port()
        self.http_port = self.connections_port
        self.rpc_port = self.connections_port
        self.cloud_port = free_port()
        self.url = f"http://127.0.0.1:{self.connections_port}"
        self.connections_url = f"https://127.0.0.1:{self.tls_port}"
        register_connections_origin(self.url)
        register_connections_origin(self.connections_url)
        self.cloud_url = f"http://127.0.0.1:{self.cloud_port}"
        self.connections_home = self.root / "connections"
        self.server_home = self.connections_home
        self.connections = None
        self.server = None
        self.connections_env = None
        self.server_env = None
        self._ingress_process = None
        self.model = None
        self._cert = self.root / "tls.crt"
        self._key = self.root / "tls.key"
        self._cert_ready = False

    def _ensure_cert(self):
        if not self._cert_ready:
            create_test_server_certificate(self._cert, self._key, "127.0.0.1", self.certificate_san)
            self._cert_ready = True

    @property
    def cert(self):
        self._ensure_cert()
        return self._cert

    @property
    def key(self):
        self._ensure_cert()
        return self._key

    def web_session(self, user):
        """The SDK and Python fixture are distinct devices, even for the same account."""
        started = data(http(self.url + "/v1/auth/login/start",
                            {"client_name": "Web acceptance", "client_kind": "web"}))
        login = started["login_id"]
        approved = http(self.cloud_url + "/v1/auth/device/approve",
                        {"session_id": login, "user_code": started["user_code"]},
                        self.users[user]["access_token"])
        require(approved.get("status") == "approved", "Web device login approval failed")
        status = self.url + "/v1/auth/login/status?" + urllib.parse.urlencode({"login_id": login})
        return wait_for(lambda: data(http(status)).get("access_token"), "Web device login")

    def web_origin(self, upstream_port):
        """Run the browser through the real HTTPS SDK path, with a per-run key."""
        proxy = TlsTcpProxy(self.cert, self.key, upstream_port, host="127.0.0.1")
        self.processes.append(proxy)
        origin = f"https://127.0.0.1:{proxy.port}"
        self.connections_allowed_origins.append(origin)
        return origin

    def web_spki(self):
        public = subprocess.run(["openssl", "x509", "-in", str(self.cert), "-pubkey", "-noout"],
                                capture_output=True, check=True).stdout
        der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "der"], input=public,
                             capture_output=True, check=True).stdout
        return base64.b64encode(hashlib.sha256(der).digest()).decode()

    def start_process(self, name, argv, env=None):
        with (REPORT / f"{name}.log").open("ab") as output:
            process = subprocess.Popen(
                argv,
                executable=shutil.which(str(argv[0])),
                close_fds=False,
                env=env,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
        self.processes.append(process)
        return process

    @staticmethod
    def stop(process):
        if process is None:
            return
        if isinstance(process, (_TlsIngressProxy, TlsTcpProxy)):
            process.close()
            return
        stop_processes([process], sig=signal.SIGINT, grace=12, kill_timeout=5)

    def config(self, home, overrides=None, *, port=None, copy_env=True):
        conf = home / "conf"
        conf.mkdir(parents=True, exist_ok=True)
        isolate = _isolate_model_env()
        config_template = (
            ROOT / "conf/talos-dev.yaml"
            if isolate
            else Path(os.environ.get("TALOS_TEST_CONFIG_TEMPLATE", ROOT / "conf/talos-dev.yaml"))
        )
        document = yaml.safe_load(config_template.read_text())
        document["gateway"].update(port=port or self.connections_port, host="127.0.0.1", auth=True)
        document["cloud"].update(
            api_base_url=self.cloud_url,
            web_base_url=self.cloud_url,
        )
        document["connections"] = {"base_url": self.connections_url, "trusted_ca_file": str(self.cert), "registration": None}
        if overrides:
            for key, value in overrides.items():
                if isinstance(value, dict) and isinstance(document.get(key), dict):
                    document[key].update(value)
                else:
                    document[key] = deepcopy(value)
        if self.dream_maintenance:
            is_connections = home == self.connections_home
            timezone = "Pacific/Honolulu" if is_connections else "Pacific/Kiritimati"
            document["timezone"] = timezone
            document["agent"]["kernel"]["timezone"] = timezone
            if not is_connections:
                document["workspaces"] = {
                    "default_workspace_id": "remote-team",
                    "definitions": [{"workspace_id": "remote-team", "root_prefix": "computer-workspaces"}],
                }
        from mock_config import apply_mock_config

        apply_mock_config(document)
        path = conf / "talos.yaml"
        path.write_text(yaml.safe_dump(document, sort_keys=False))
        if copy_env:
            env_dst = home / ".env"
            if isolate:
                env_dst.write_text("")
                env_dst.chmod(0o600)
            else:
                env_template = Path(os.environ.get("TALOS_TEST_ENV_TEMPLATE", ROOT / ".env"))
                if env_template.is_file():
                    shutil.copyfile(env_template, env_dst)
                    env_dst.chmod(0o600)
        base_env = (
            {k: v for k, v in os.environ.items() if not k.startswith("TALOS_LLM_")}
            if isolate
            else dict(os.environ)
        )
        return dict(
            base_env,
            TALOS_HOME=str(home),
            TALOS_CONFIG=str(path),
            TALOS_RESOURCE_DIR=str(ROOT),
        )

    def start_cloud(self):
        cloud_server = Path(os.environ["TALOS_CLOUD_SERVER_BIN"])
        cloud_config = self.root / "cloud.yaml"
        cloud_config.write_text(
            yaml.safe_dump(
                {
                    "server": {
                        "bind_addr": f"127.0.0.1:{self.cloud_port}",
                        "api_base_url": self.cloud_url,
                        "cloud_base_url": self.cloud_url,
                    },
                    "database": {
                        "type": "sqlite",
                        "url": f"sqlite://{self.root}/cloud.db?mode=rwc",
                    },
                }
            )
        )
        self.start_process(
            "cloud",
            [str(cloud_server)],
            dict(os.environ, TALOS_CLOUD_CONFIG_PATH=str(cloud_config)),
        )
        wait_for(lambda: http(self.cloud_url + "/v1/auth/config"), "Cloud startup")
        # Cloud gives the first account admin privileges; owner-isolation cases
        # need two subsequent regular users, not an administrator.
        for user in ("admin", "alice", "bob"):
            name = f"{user}-{uuid.uuid4().hex[:16]}"
            password = uuid.uuid4().hex + "Aa1!"
            registered = http(
                self.cloud_url + "/v1/auth/register",
                {"email": f"{name}@example.com", "username": name, "password": password},
            )
            require("error" not in registered, f"Cloud registration failed: {registered}")
            self.users[user] = http(
                self.cloud_url + "/v1/auth/login",
                {"identifier": name, "password": password},
            )
            require("access_token" in self.users[user], "Cloud login failed; inspect Cloud log")

    def start_connections_server(self):
        forget_connections_enrollments(self.url)
        forget_connections_enrollments(self.connections_url)
        self.connections_env = self.config(
            self.connections_home,
            {},
            port=self.connections_port,
            copy_env=False,
        )
        product = yaml.safe_load(Path(self.connections_env['TALOS_CONFIG']).read_text())
        connections_config = write_connections_config(self.connections_home, product,
            port=self.connections_port, base_url=product['connections']['base_url'],
            preview_base_url=getattr(self, 'preview_base_url', None))
        self.connections_env.pop('TALOS_CONFIG', None)
        self.connections_env['TALOS_CONNECTIONS_CONFIG'] = str(connections_config)
        if self.connections_allowed_origins:
            profile = yaml.safe_load(connections_config.read_text())
            profile['connections']['allowed_origins'] = self.connections_allowed_origins
            connections_config.write_text(yaml.safe_dump(profile, sort_keys=False))
        self.server_env = self.connections_env
        connections_bin = _resolve_binary(
            "TALOS_E2E_CONNECTIONS_BIN",
            "talos-rs/target/debug/talos-connections",
        )
        self.connections = self.start_process("connections", [connections_bin], self.connections_env)
        self.server = self.connections
        health = wait_for(lambda: http(self.url + "/health"), "talos-connections startup")
        require(
            health.get("cloud_auth_url") == self.cloud_url,
            f"talos-connections advertised unexpected cloud_auth_url: {health}",
        )
        if self._ingress_process is None or self._ingress_process.poll() is not None:
            caddy_bin = shutil.which(os.environ.get("TALOS_E2E_CADDY_BIN", "caddy"))
            if caddy_bin is not None:
                caddyfile = write_ingress_caddyfile(
                    self.root,
                    f"https://127.0.0.1:{self.tls_port}",
                    f"http://127.0.0.1:{self.connections_port}",
                    cert=self.cert,
                    key=self.key,
                )
                self._ingress_process = self.start_process(
                    "ingress",
                    [caddy_bin, "run", "--config", str(caddyfile)],
                    caddy_env(self.root),
                )
            else:
                self._ingress_process = _TlsIngressProxy(
                    self.cert,
                    self.key,
                    self.connections_port,
                    host="127.0.0.1",
                    port=self.tls_port,
                )
                self.processes.append(self._ingress_process)
        wait_for(
            lambda: http_json_response(
                self.connections_url + "/health",
                cafile=str(self.cert),
            )[1].get("cloud_auth_url") == self.cloud_url,
            "talos-connections TLS ingress startup",
        )
        return self.connections

    def start_server(self):
        return self.start_connections_server()

    def start_connections(self):
        """Start real Cloud Auth (or contract auth fixture) and standalone talos-connections."""
        if self.contract_auth:
            cw_dir = str(ROOT / "talos-e2e/scripts/computer_workspace")
            if cw_dir not in sys.path:
                sys.path.insert(0, cw_dir)
            from deletion_auth_fixture import start_contract_connections

            start_contract_connections(self)
            return
        self.start_cloud()
        self.start_connections_server()

    def enroll_node(self, user, display_name, credential_expires_at=None):
        expires_at = int(time.time()) + 3600 if credential_expires_at is None else int(credential_expires_at)
        body = {
            "displayName": display_name,
            "credentialExpiresAt": expires_at,
        }
        created = data(
            http(
                self.url + "/v1/computers",
                body,
                token=self.users[user]["access_token"],
            )
        )
        return created["node"]["nodeId"], created["credential"]["token"], created

    def start_node(
        self,
        name,
        owner="alice",
        *,
        node_id=None,
        credential_token=None,
        port=None,
        wait_ready=True,
        credential_expires_at=None,
        config_overrides=None,
    ):
        existing = self.nodes.get(name)
        home = existing["home"] if existing else self.root / name
        port = port or (existing["port"] if existing else free_port())
        if node_id is None:
            if existing is not None:
                node_id = existing["node_id"]
                credential_token = credential_token or existing["token"]
                owner = existing["owner"]
            else:
                node_id, credential_token, _ = self.enroll_node(
                    owner, name, credential_expires_at=credential_expires_at
                )
        require(credential_token is not None, f"Missing credential token for node {name}")
        cred_file = home / "conf/node.credential"
        cred_file.parent.mkdir(parents=True, exist_ok=True)
        cred_file.write_text(credential_token)
        cred_file.chmod(0o600)
        overrides = {"connections": {"base_url": self.connections_url, "trusted_ca_file": str(self.cert),
            "registration": registration(self.connections_url, node_id, cred_file)}}
        if config_overrides:
            overrides.update(config_overrides)
        env = self.config(home, overrides, port=port, copy_env=True)
        server_bin = _resolve_binary("TALOS_E2E_SERVER_BIN", "talos-rs/target/debug/talos-server")
        proc = self.start_process(name, [server_bin], env)
        node_url = f"http://127.0.0.1:{port}"
        # The local Server forwards the caller's signed request to Connections.
        register_connections_origin(node_url, control_origin=self.url)
        record = {
            "name": name,
            "owner": owner,
            "node_id": node_id,
            "token": credential_token,
            "home": home,
            "port": port,
            "url": node_url,
            "workspace": home / "workspace-talos",
            "credential_file": cred_file,
            "env": env,
            "process": proc,
        }
        self.nodes[name] = record
        if wait_ready:
            wait_for(lambda: http(node_url + "/health"), f"{name} local HTTP health")
            wait_for(
                lambda: bool(self.info(name, owner).get("available")),
                f"{name} outbound WSS relay registration",
            )
            data(http(node_url + "/v1/user", token=self.users[owner]["access_token"]))
        return record

    def start(self, require_model=True):
        self.start_connections()
        for user in ("alice", "bob"):
            (self.connections_home / "workspace-talos" / self.users[user]["user"]["user_id"]).mkdir(
                parents=True, exist_ok=True
            )
        for name in self.node_names:
            self.start_node(name, owner="alice")
        if require_model:
            primary_id = self.nodes[self.node_names[0]]["node_id"]
            models = data(
                http(
                    self.url + "/v1/models",
                    token=self.users["alice"]["access_token"],
                    computer_id=primary_id,
                )
            )["models"]
            require(bool(models), "No models configured on talos-server")
            self.model = _select_model(models)

    def resolve_node_id(self, node_name_or_id):
        if node_name_or_id in self.nodes:
            return self.nodes[node_name_or_id]["node_id"]
        return node_name_or_id

    def node_http(self, user, node_name_or_id, path, body=None, *, method=None, via=None, timeout=30):
        base = (via or self.url).rstrip("/")
        node_id = self.resolve_node_id(node_name_or_id) if node_name_or_id else None
        token = self.users[user]["access_token"] if user else None
        return http_status(
            f"{base}{path}",
            body,
            token=token,
            timeout=timeout,
            method=method,
            computer_id=node_id,
        )

    def info(self, name, user=None):
        owner = user or self.nodes[name]["owner"]
        return data(
            http(
                f"{self.url}/v1/computers/{self.nodes[name]['node_id']}",
                token=self.users[owner]["access_token"],
            )
        )

    def model_selection(self):
        require(self.model is not None, "Cluster model not initialized")
        return {
            "modelRef": {"provider": self.model["provider"], "id": self.model["id"]},
            "reasoningEffort": None,
        }

    def start_turn(
        self,
        user,
        prompt,
        session=None,
        file_ids=(),
        node_id=None,
        project_id=None,
        via=None,
        provider_kind="kernel",
    ):
        if node_id is None and session is None:
            node_id = next(node["node_id"] for node in self.nodes.values() if node["owner"] == user)
        target_id = self.resolve_node_id(node_id) if node_id is not None else None
        session = session or f"sess_{uuid.uuid4().hex}"
        payload = {
            "sessionId": session,
            "modelSelection": self.model_selection(),
            "userPermissionMode": "fullAccess",
            "input": {
                "content": [{"type": "text", "text": prompt}]
                + [{"type": "file", "fileId": file_id} for file_id in file_ids]
            },
        }
        if provider_kind is not None:
            payload["providerKind"] = provider_kind
        if target_id is not None:
            payload["nodeId"] = target_id
        if project_id is not None:
            payload["projectId"] = project_id
        base = (via or self.url).rstrip("/")
        response = http(
            base + "/v1/turns/start",
            payload,
            token=self.users[user]["access_token"],
            computer_id=target_id,
        )
        return session, response

    def turn(self, user, prompt, session=None, timeout=90, node_id=None, project_id=None, via=None, provider_kind="kernel"):
        target_id = self.resolve_node_id(node_id) if node_id is not None else None
        session, response = self.start_turn(
            user,
            prompt,
            session,
            node_id=target_id,
            project_id=project_id,
            via=via,
            provider_kind=provider_kind,
        )
        ack = data(response)
        events = self.events(user, session, ack["turnId"], timeout, node_id=target_id, via=via)
        require(
            events[-1]["payload"]["type"] == "turnCompleted",
            f"Turn did not complete: {events[-1]['payload']}",
        )
        sequences = [event["sequence"] for event in events]
        require(
            sequences == list(range(sequences[0], sequences[-1] + 1)),
            f"Relay lost progress events: {sequences}",
        )
        text = self.extract_final_text(events)
        return session, text, events

    def create_agent(
        self,
        user,
        node_name_or_id,
        agent_id,
        name,
        description="",
        provider_kind="kernel",
        enabled=True,
        via=None,
        model_selection=None,
    ):
        node_id = self.resolve_node_id(node_name_or_id)
        payload = {
            "agentRef": {"nodeId": node_id, "agentId": agent_id},
            "name": name,
            "enabled": enabled,
            "description": description,
            "providerKind": provider_kind,
            "avatar": {"type": "preset", "shape": "orbit", "color": "blue"},
            "modelSelection": model_selection if model_selection is not None else self.model_selection(),
        }
        status, body = self.node_http(user, node_id, "/v1/agents", payload, via=via)
        require(status in (200, 201), f"Create agent failed ({status}): {body}")
        return data(body)

    def send_session(
        self,
        user,
        node_name_or_id,
        session_id,
        input_payload,
        *,
        timeout=90,
        via=None,
        client_request_id=None,
    ):
        node_id = self.resolve_node_id(node_name_or_id)
        req_id = client_request_id or f"req_{uuid.uuid4().hex}"
        if isinstance(input_payload, str):
            encoded_input = {"type": "text", "text": input_payload}
        else:
            encoded_input = input_payload
        status, body = self.node_http(
            user,
            node_id,
            f"/v1/sessions/{urllib.parse.quote(session_id)}/send",
            {
                "clientRequestId": req_id,
                "sessionId": session_id,
                "input": encoded_input,
            },
            via=via,
        )
        require(status in (200, 202), f"session/send failed ({status}): {body}")
        ack = data(body)
        turn_id = ack["turn"]["turnId"]
        events = self.events(user, session_id, turn_id, timeout, node_id=node_id, via=via)
        require(
            events[-1]["payload"]["type"] == "turnCompleted",
            f"Session send turn did not complete: {events[-1]['payload']}",
        )
        return ack, self.extract_final_text(events), events

    @staticmethod
    def extract_final_text(events):
        return "".join(
            block["content"]["data"]["text"]
            for event in events
            if event["payload"]["type"] == "messageCompleted"
            for block in event["payload"]["data"]["blocks"]
            if block["content"]["type"] == "assistantText"
            and block["content"]["data"]["phase"] == "finalAnswer"
        )

    def events(self, user, session, turn, timeout=90, after=None, node_id=None, via=None, *, primary=False):
        token = self.users[user]["access_token"]
        base = (via or self.url).rstrip("/")
        url = f"{base}/v1/sessions/{urllib.parse.quote(session)}/events?limit=10000&turn_id={urllib.parse.quote(turn)}"
        if after:
            url += "&after_event_id=" + urllib.parse.quote(after)
        cmd = [
            "curl",
            "-fsSN",
            "--max-time",
            str(timeout),
            "-H",
            f"Authorization: Bearer {token}",
        ]
        if node_id is not None:
            signed = signed_computer_headers(url, token, self.resolve_node_id(node_id))
            for name, value in signed.items():
                if name.lower() != "authorization":
                    cmd.extend(["-H", f"{name}: {value}"])
        cmd.append(url)
        process = subprocess.Popen(
            cmd,
            executable=shutil.which("curl"),
            close_fds=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        events, pending = [], b""
        started = time.monotonic()
        selector = selectors.DefaultSelector()
        selector.register(process.stdout, selectors.EVENT_READ)
        try:
            suffix = "_resumed" if after else ""
            with (REPORT / f"{session}_{turn}{suffix}.jsonl").open("w") as log:
                while time.monotonic() - started < timeout:
                    if not selector.select(timeout=0.5):
                        continue
                    chunk = os.read(process.stdout.fileno(), 65536)
                    if not chunk:
                        active = self.active_turns(session)
                        exit_code = process.wait(timeout=5)
                        stderr = process.stderr.read().decode(errors="replace")[-4096:]
                        raise AssertionError(
                            f"SSE ended without terminal event; curl_exit={exit_code}, "
                            f"curl_stderr={stderr!r}, active_turn={active}"
                        )
                    pending += chunk
                    while b"\n\n" in pending:
                        frame, pending = pending.split(b"\n\n", 1)
                        for line in frame.splitlines():
                            if not line.startswith(b"data: "):
                                continue
                            record = json.loads(line[6:])
                            log.write(
                                json.dumps(
                                    {
                                        "received_after_seconds": round(time.monotonic() - started, 3),
                                        "record": record,
                                    }
                                )
                                + "\n"
                            )
                            log.flush()
                            timeline = record.get("event", {})
                            if primary and timeline.get("type") == "systemNotice":
                                notice = timeline["data"]
                                content = notice["notice"]["content"]
                                if content["type"] == "primaryOutcome":
                                    require(
                                        notice["identity"] == {"sessionId": session, "turnId": turn},
                                        "Unexpected Primary outcome identity in SSE",
                                    )
                                    return events, content["data"]
                            if timeline.get("type") != "agent":
                                continue
                            event = timeline["data"]
                            require(event["identity"]["turnId"] == turn, "Unexpected Turn in SSE")
                            if primary:
                                payload = event["payload"]
                                require(
                                    event["identity"]["sessionId"] == session
                                    and payload["type"] == "messageCompleted"
                                    and payload["data"]["role"] == "user",
                                    "Unexpected public Primary event",
                                )
                            events.append(event)
                            if event["payload"]["type"] in ("turnCompleted", "turnFailed", "waitingForInput"):
                                return events
                active = self.active_turns(session)
                raise AssertionError(
                    f"No terminal event within {timeout}s; active_turn={active}; "
                    f"inspect talos-connections / talos-server logs"
                )
        finally:
            selector.close()
            if process.poll() is None:
                process.terminate()
            process.communicate(timeout=5)

    def node_query(self, name, sql, params=()):
        db_path = self.nodes[name]["home"] / "data/talos.db"
        with sqlite3.connect(f"file:{db_path}?mode=ro", uri=True) as conn:
            return conn.execute(sql, params).fetchall()

    def connections_query(self, sql, params=()):
        db_path = self.connections_home / "data/talos-connections.db"
        with sqlite3.connect(f"file:{db_path}?mode=ro", uri=True) as conn:
            return conn.execute(sql, params).fetchall()

    def active_turns(self, session):
        results = {}
        for name, node in self.nodes.items():
            db_path = node["home"] / "data/talos.db"
            if db_path.is_file():
                with sqlite3.connect(f"file:{db_path}?mode=ro", uri=True) as conn:
                    rows = conn.execute(
                        "SELECT session_key, active_turn_id FROM sessions WHERE session_key=?",
                        (session,),
                    ).fetchall()
                    if rows:
                        results[name] = rows
        return results

    def last_node_event(self, name, session):
        generation, offset, size = self.node_query(
            name,
            "SELECT generation, body_offset, body_bytes FROM execution_events "
            "WHERE session_id=? ORDER BY event_offset DESC LIMIT 1",
            (session,),
        )[0]
        digest = hashlib.sha256(session.encode()).hexdigest()
        path = self.nodes[name]["home"] / "data/history" / f"{digest}-{generation}.jsonl"
        with path.open("rb") as source:
            source.seek(offset)
            return json.loads(source.read(size))

    def wait_node_settlement(self, name, session_id):
        marker_name = hashlib.sha256(session_id.encode()).hexdigest() + ".json"
        marker_path = self.nodes[name]["home"] / "data/execution-admission" / marker_name

        def settled():
            marker = json.loads(marker_path.read_text())
            return marker["active"] is None and marker["cleanup_confirmed"]

        wait_for(settled, "Node terminal cursor committed before restart", 40)

    def verify_file(self, name, filename, marker):
        matches = list(self.nodes[name]["home"].rglob(filename))
        require(
            len(matches) == 1 and matches[0].read_text() == marker,
            f"{name}: missing or incorrect {filename} (found {len(matches)})",
        )
        for other, node in self.nodes.items():
            if other != name:
                require(not list(node["home"].rglob(filename)), f"{filename} leaked to {other}")
        require(
            not list(self.connections_home.rglob(filename)),
            f"{filename} was written on talos-connections",
        )

    def close(self):
        for process in reversed(self.processes):
            self.stop(process)
        if os.environ.get("TALOS_MULTI_COMPUTER_KEEP_TMP") == "1":
            print(f"DETAIL retained_fixture={self.root}", flush=True)
        else:
            shutil.rmtree(self.root, ignore_errors=True)
