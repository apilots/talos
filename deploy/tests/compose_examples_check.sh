#!/usr/bin/env bash
# Render published deployment examples only; never start containers or use SSH.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
mkdir -p "$root/output"
fixture="$(mktemp -d "$root/output/compose-examples.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
mkdir -p "$fixture/server"
cp "$root/deploy/docker/talos-server/.env.example" "$fixture/server/.env"
cp "$root/deploy/docker/talos-server/docker-compose.yml" "$fixture/server/"
cp "$root/deploy/docker/talos-server/compose.production.yml" "$fixture/server/"
cp "$root/deploy/docker/talos-server/compose.managed-worker.yml" "$fixture/server/"
cp "$root/deploy/docker/talos-server/chromium-seccomp.json" "$fixture/server/"
(cd "$fixture/server" && docker compose config --format json) > "$fixture/basic.json"
(cd "$fixture/server" && docker compose -f compose.production.yml config --format json) > "$fixture/production.json"
(cd "$fixture/server" && TALOS_DOCKER_GID=123 TALOS_DOCKER_SOCKET=/var/run/docker.sock docker compose -f compose.production.yml \
  -f compose.managed-worker.yml config --format json) > "$fixture/managed-worker.json"
python3 - "$fixture" <<'PY'
import json
from pathlib import Path
import sys

fixture = Path(sys.argv[1])
basic = json.loads((fixture / "basic.json").read_text())
production = json.loads((fixture / "production.json").read_text())
managed = json.loads((fixture / "managed-worker.json").read_text())
for config in (basic, production):
    service_name = "talos-server"
    assert set(config["services"]) == {service_name}
    service = config["services"][service_name]
    assert service["image"].startswith("ghcr.io/apilots/" + service_name + ":v")
    assert not any(key.startswith("TALOS_LLM_") for key in service["environment"])
    assert int(service["shm_size"]) >= 1024 ** 3
    options = [value.replace(":", "=", 1) for value in service["security_opt"]]
    assert "no-new-privileges=true" in options, options
    profile = next(value.split("=", 1)[1] for value in options if value.startswith("seccomp="))
    profile = Path(profile)
    if not profile.is_absolute():
        profile = fixture / "server" / profile
    assert json.loads(profile.read_text())["defaultAction"] == "SCMP_ACT_ERRNO"
service = production["services"]["talos-server"]
assert production["volumes"]["talos-data"]["external"]
assert production["volumes"]["talos-data"]["name"] == "talos-server_talos-data"
assert {port["target"] for port in service["ports"]} == {8080, 9443}
tls = next(mount for mount in service["volumes"] if mount["target"] == "/run/talos-tls")
assert tls["read_only"] and not tls.get("bind", {}).get("create_host_path", False)
assert service["environment"]["TALOS_HOME"] == "/home/talos/.talos"
for profile in (basic, production):
    assert all(mount["target"] != "/var/run/docker.sock" for mount in profile["services"]["talos-server"]["volumes"])
assert set(managed["services"]) == {"talos-server"}
managed_server = managed["services"]["talos-server"]
assert managed_server["group_add"] == ["123"]
socket = next(mount for mount in managed_server["volumes"] if mount["target"] == "/var/run/docker.sock")
assert socket["type"] == "bind" and socket["source"] == "/var/run/docker.sock"
assert not socket.get("bind", {}).get("create_host_path", False)
print("PASS: Server basic/production and managed Worker overlay Compose examples; optional provider keys remain omitted.")
PY
