"""One-time product configuration conversion for the 0.1.23 offline importer."""

import os
from pathlib import Path
from urllib.parse import urlsplit

from ruamel.yaml import YAML

OLD = "https://agent.talos.love"
NEW = "https://connections.talos.love"


def origin(raw):
    url = urlsplit(raw)
    if (
        url.scheme != "https"
        or not url.hostname
        or url.username is not None
        or url.path not in ("", "/")
        or any(c in raw for c in "?#\\")
        or any(c.isspace() for c in raw)
        or url.port == 0
    ):
        raise ValueError("invalid HTTPS origin")
    host = url.hostname
    if ":" in host:
        host = f"[{host}]"
    return f"https://{host}" + (f":{url.port}" if url.port not in (None, 443) else "")


def consistent(values, normalize=lambda value: value):
    values = [v for v in values if v is not None]
    if len({normalize(v) for v in values}) > 1:
        raise ValueError("conflicting settings")
    return values[0] if values else None


def convert(home: Path, stage: Path, *, config=None, tls_verified=False):
    """Read a private snapshot and write only to the staging home."""
    yaml = YAML(typ="safe", pure=True)
    yaml.default_flow_style = False
    path = stage / "conf/talos.yaml"
    doc = yaml.load(config or path)
    cloud = doc["cloud"]
    node = doc.pop("agent_node", None) or {}
    runner = node.get("runner") or {}
    current = doc.get("connections") or {}
    old_url = cloud.pop("agent_base_url", None)
    issuer = consistent(
        [runner.get(k) for k in ("control_plane_endpoint", "connections_endpoint")],
        origin,
    )
    if runner and not issuer:
        raise ValueError("missing registration issuer")
    endpoint = consistent([old_url, current.get("base_url"), issuer], origin)
    if not endpoint:
        raise ValueError("missing origin")
    ca = consistent(
        [
            cloud.pop("agent_trusted_ca_file", None),
            current.get("trusted_ca_file"),
            runner.get("trusted_ca_file"),
        ]
    )
    retired = origin(endpoint) == OLD
    registration = current.get("registration")
    if runner:
        if registration:
            raise ValueError("multiple registrations")
        registration = {
            "issuer": issuer,
            "node_id": runner["node_id"],
            "credential_file": runner["credential_file"],
        }
    if registration:
        if origin(registration["issuer"]) != origin(endpoint):
            raise ValueError("issuer mismatch")
        credential = Path(registration["credential_file"])
        if (
            credential.parent != home / "conf"
            or not credential.name.endswith(".credential")
            or not registration["node_id"]
            or registration["node_id"] == "local"
        ):
            raise ValueError("invalid credential reference")
        staged = stage / "conf" / credential.name
        if staged.is_symlink() or not staged.is_file():
            raise ValueError("unavailable credential")
        if retired:
            # The complete protected backup retains this issuer's secret.
            staged.unlink()
            registration = None
        elif staged.stat().st_mode & 0o077 or not staged.read_bytes().strip():
            raise ValueError("unprotected credential")
    doc["connections"] = {
        "base_url": NEW if retired else endpoint,
        "trusted_ca_file": ca,
        "registration": registration,
    }
    if retired:
        # The old grant remains available only for rollback.
        (stage / "auth/cloud-session.json").unlink(missing_ok=True)
    automation = doc.setdefault("automation", {})
    automation.setdefault("dream_memory_maintenance_paused_hosts", [])
    automation.setdefault("profile_usage_retention_paused_hosts", [])
    agent = doc.get("agent", {})
    agent.pop("command_idempotency_ttl_hours", None)
    bootstrap = agent.get("kernel", {}).get("prompt", {}).get("bootstrap", {})
    for name in (
        "auto_create_missing_files",
        "include_soul",
        "include_user",
        "include_heartbeat",
    ):
        bootstrap.pop(name, None)
    doc.pop("channels", None)
    if "talos" in doc:
        talos = doc["talos"]
        talos.pop("worker", None)
        if "server" in talos:
            talos["server"].pop("runtime", None)
            if not talos["server"]:
                del talos["server"]
        if not talos:
            del doc["talos"]
    if path.is_symlink():
        raise ValueError("unexpected config symlink")
    yaml.dump(doc, path)
    os.chmod(path, 0o600)
    if yaml.load(path) != doc:
        raise ValueError("configuration round-trip mismatch")
    return ["verify-new-origin-trust"] if retired and not tls_verified else []
