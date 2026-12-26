#!/usr/bin/env bash
# Render published deployment examples only; never start containers or use SSH.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/compose-examples.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
mkdir -p "$fixture/server"
cp "$root/deploy/docker/talos-server/.env.example" "$fixture/server/.env"
cp "$root/deploy/docker/talos-server/docker-compose.yml" "$fixture/server/"
cp "$root/deploy/docker/talos-server/compose.production.yml" "$fixture/server/"
cp "$root/deploy/docker/talos-server/chromium-seccomp.json" "$fixture/server/"
(cd "$fixture/server" && docker compose config --format json) > "$fixture/basic.json"
(cd "$fixture/server" && docker compose -f compose.production.yml config --format json) > "$fixture/production.json"
python3 - "$fixture" <<'PY'
import json
from pathlib import Path
import sys

fixture = Path(sys.argv[1])
basic = json.loads((fixture / "basic.json").read_text())
production = json.loads((fixture / "production.json").read_text())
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
assert {port["target"] for port in service["ports"]} == {8080}
assert all(mount["target"] != "/run/talos-tls" for mount in service["volumes"])
assert service["environment"]["TALOS_HOME"] == "/home/talos/.talos"
for profile in (basic, production):
    assert all(mount["target"] != "/var/run/docker.sock" for mount in profile["services"]["talos-server"]["volumes"])
print("PASS: Server basic/production Compose examples; optional provider keys remain omitted.")
PY

connections="$root/deploy/docker/talos-connections"
export TALOS_CONNECTIONS_DIGEST="sha256:$(printf '%064d' 1)"
bash "$connections/check.sh"
docker compose -f "$connections/compose.yaml" config --format json > "$fixture/connections.json"
python3 - "$fixture/connections.json" <<'PY'
import json
import os
import sys
from pathlib import Path

config = json.loads(Path(sys.argv[1]).read_text())
service = config["services"]["talos-connections"]
assert service["image"] == "ghcr.io/apilots/talos-connections@" + os.environ["TALOS_CONNECTIONS_DIGEST"]
port, = service["ports"]
assert (port["host_ip"], str(port["published"]), port["target"]) == ("127.0.0.1", "18080", 8080)
volume, = service["volumes"]
assert volume["source"] == "connections-home"
assert volume["target"] == service["environment"]["TALOS_HOME"] == "/home/talos/.talos"
probe = service["healthcheck"]["test"][1]
assert '"service":"talos-connections"' in probe and '"auth_enabled":true' in probe
print("PASS: pinned Connections image, persistent home and authenticated loopback health.")
PY
