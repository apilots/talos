"""Check synthetic cross-language SDK values against the repository's Gateway schema."""

import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from jsonschema import Draft7Validator

from check_parity import read_rust_protocol_version
from wire_schema import HERE, rpc_signatures, type_name, wire_definitions


def check_methods(definitions: dict) -> None:
    req, res = rpc_signatures(definitions)
    requests = {k: type_name(v) for k, v in req.items()}
    results = {k: type_name(v) for k, v in res.items()}
    generated = HERE.parents[1] / "talos-app/ts-sdk/packages/core/src/generated"
    source = (generated / "app-protocol.ts").read_text()
    version = json.loads(re.search(r"export const PROTOCOL_VERSION = (.*?) as const", source)[1])
    if version != read_rust_protocol_version(HERE.parents[1]):
        raise ValueError("Protocol version mismatch")
    protocol = source.split("export type ClientRequestParams = ", 1)[1].split(";", 1)[0]
    client = (generated / "gateway-client.ts").read_text().split("interface GatewayRpcResults {", 1)[1].split("}", 1)[0]
    params = dict(re.findall(r'"method": "([^"]+)", "params": (\w+)', protocol))
    responses = dict(re.findall(r'"([^"]+)": (?:AppProtocol\.)?(\w+);', client))
    if requests.keys() != results.keys() or requests != params or results != responses:
        keys = requests.keys() | results.keys() | params.keys() | responses.keys()
        drift = [k for k in keys if requests.get(k) != params.get(k) or results.get(k) != responses.get(k)]
        raise ValueError(f"Gateway signatures differ for {sorted(drift)}")
    print(f"Verified {len(requests)} Gateway request and result pairs against TypeScript")


def check_routes(definitions: dict) -> None:
    rows = json.loads((HERE / "gateway-http.json").read_text())
    expected = {}
    for row in rows:
        name = row["wire"]
        if name in expected or name not in definitions["GatewayRpcResults"]["properties"]:
            raise ValueError(f"Unexpected or duplicate route {name}")
        route = [row[key] for key in ("verb", "path", "mode")]
        if row["scope"] != "none":
            route.append(row["scope"])
        expected[name] = route
    ts = HERE.parents[1] / "talos-app/ts-sdk/packages/core/src/generated/gateway-client.ts"
    table = ts.read_text().split("export const GATEWAY_HTTP_ROUTES = {", 1)[1].split("} as const", 1)[0]
    actual = json.loads("{" + re.sub(r",\s*$", "", table) + "}")
    if not expected or actual != expected:
        drift = [key for key in actual.keys() | expected.keys() if actual.get(key) != expected.get(key)]
        raise ValueError(f"HTTP contract mismatch for {sorted(drift)}")
    print(f"Verified {len(rows)} Gateway HTTP routes against TypeScript")


def typecheck(cases: list, definitions: dict) -> None:
    """Compile the same fixtures as TS callers, without widening literals to string."""
    root = HERE.parents[1]
    path = root / "talos-app/ts-sdk/packages/core/src/generated/gateway-client"
    req, res = rpc_signatures(definitions)
    requests = {type_name(v): k for k, v in req.items() if "$ref" in v}
    results = {type_name(v): k for k, v in res.items() if "$ref" in v}
    source = [f'import type {{ GatewayRpcParams, GatewayRpcMethodMap }} from "{path.as_posix()}";']
    for index, fixture in enumerate(cases):
        kind = fixture["type"]
        typ = (f'GatewayRpcParams<"{requests[kind]}">' if kind in requests else
               f'GatewayRpcMethodMap["{results[kind]}"]["result"]')
        source.append(f'const case{index}: {typ} = {json.dumps(fixture["value"])};')
    with TemporaryDirectory(dir=HERE) as tmp:
        file = Path(tmp) / "cases.ts"
        file.write_text("\n".join(source))
        subprocess.run(["pnpm", "--dir", str(path.parents[2]), "exec", "tsc", "--noEmit",
                        "--strict", "--skipLibCheck", "--target", "ES2022", "--moduleResolution", "bundler",
                        "--module", "esnext", str(file)], check=True)
    print(f"Type-checked {len(cases)} TypeScript examples")


def check_primary_outcomes(definitions: dict) -> None:
    rows = json.loads((HERE / "primary-outcomes.json").read_text())
    kinds = {
        variant["enum"][0]
        for variant in definitions["PrimaryTurnOutcomeKind"]["oneOf"]
    }
    seen = set()
    for row in rows:
        name = row.get("name")
        if not name or name in seen:
            raise ValueError(f"Invalid or duplicate primary outcome {name!r}")
        seen.add(name)
        if row.get("status") not in {"completed", "stopped", "failed"}:
            raise ValueError(f"Unexpected status {row.get('status')!r} in {name}")
        if row.get("expected") not in {"completed", "quiet", "failed"}:
            raise ValueError(f"Unexpected expected outcome {row.get('expected')!r} in {name}")
        notice = row.get("notice")
        if notice is not None:
            kind = notice.get("kind")
            if kind not in kinds:
                raise ValueError(f"Unknown PrimaryTurnOutcomeKind {kind!r} in {name}")
    if not seen:
        raise ValueError("Missing primary outcome cases")
    print(f"Validated {len(seen)} primary outcome cases")


def inventory_digest(inventory: dict) -> str:
    payload = {
        key: inventory[key]
        for key in ("schemaVersion", "protocolVersion", "fixtureVersion", "counts", "profiles", "operations")
    }
    canonical = json.dumps(payload, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return "sha256:" + hashlib.sha256(canonical).hexdigest()


def check_inventory(definitions: dict, inventory: dict | None = None) -> None:
    if inventory is None:
        inventory = json.loads((HERE / "inventory.json").read_text())
    if inventory.get("schemaVersion") != 1:
        raise ValueError(f"Unexpected inventory schemaVersion {inventory.get('schemaVersion')!r}")
    if inventory.get("protocolVersion") != read_rust_protocol_version(HERE.parents[1]):
        raise ValueError(f"Inventory protocolVersion mismatch: {inventory.get('protocolVersion')!r}")
    if inventory.get("fixtureVersion") != "1":
        raise ValueError(f"Unexpected inventory fixtureVersion {inventory.get('fixtureVersion')!r}")
    expected_digest = inventory_digest(inventory)
    if inventory.get("digest") != expected_digest:
        raise ValueError(f"Inventory digest mismatch: expected {expected_digest}, got {inventory.get('digest')!r}")

    profiles = inventory.get("profiles") or {}
    required_profiles = {"remote_client", "local_ipc", "embedded"}
    if set(profiles.keys()) != required_profiles:
        raise ValueError(f"Unexpected inventory profiles {sorted(profiles.keys())}")

    ops = inventory.get("operations") or []
    ids = [op["id"] for op in ops]
    if len(ids) != len(set(ids)) or ids != sorted(ids):
        raise ValueError("Inventory operations must be unique and sorted by id")

    rpc_ops = [op for op in ops if op["kind"] == "rpc"]
    non_rpc_ops = [op for op in ops if op["kind"] != "rpc"]
    expected_rpcs = set(definitions["GatewayRpcResults"]["properties"].keys())
    actual_rpcs = {op["id"] for op in rpc_ops}
    if actual_rpcs != expected_rpcs:
        raise ValueError(f"Inventory RPC mismatch: {sorted(actual_rpcs ^ expected_rpcs)}")

    routes = {row["wire"]: row for row in json.loads((HERE / "gateway-http.json").read_text())}
    generated_count = 0
    manual_count = 0
    for op in ops:
        if set((op.get("profiles") or {}).keys()) != required_profiles:
            raise ValueError(f"Incomplete profile classification on {op['id']}")
        if not op.get("transports"):
            raise ValueError(f"Missing transports on {op['id']}")
        if flag := op.get("capabilityFlag"):
            if definitions["ServerCapabilities"]["properties"].get(flag, {}).get("type") != "boolean":
                raise ValueError(f"Unknown capability flag {flag} on {op['id']}")
        if "optional" in op["profiles"].values() and not op.get("capabilityFlag"):
            raise ValueError(f"Optional operation {op['id']} missing capabilityFlag")
        if op["kind"] == "rpc" and op.get("http"):
            source = op["http"]["source"]
            if source == "generated":
                generated_count += 1
                expected = routes.get(op["id"])
                actual = {k: op["http"][k] for k in ("verb", "path", "mode", "scope")}
                if not expected or actual != {k: expected[k] for k in ("verb", "path", "mode", "scope")}:
                    raise ValueError(f"Generated HTTP route mismatch for {op['id']}")
            elif source in ("manual", "rpc_dispatch"):
                manual_count += 1

    generated = {op["id"] for op in rpc_ops if op.get("http", {}).get("source") == "generated"}
    if generated != routes.keys():
        raise ValueError(f"Generated HTTP table differs from inventory: {sorted(generated ^ routes.keys())}")
    expected_counts = {
        "totalOperations": len(ops),
        "rpcOperations": len(rpc_ops),
        "generatedHttpRoutes": generated_count,
        "manualHttpRoutes": manual_count,
        "explicitNonRpcOperations": len(non_rpc_ops),
    }
    if inventory.get("counts") != expected_counts or generated_count != len(routes):
        raise ValueError(f"Inventory counts mismatch: expected {expected_counts}, got {inventory.get('counts')!r}")
    print(f"Verified inventory.json ({len(ops)} operations, {len(rpc_ops)} RPCs, digest ok)")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--typescript", action="store_true")
    args = parser.parse_args()
    definitions = wire_definitions()
    check_methods(definitions)
    check_routes(definitions)
    check_inventory(definitions)
    check_primary_outcomes(definitions)
    cases = json.loads((HERE / "cases.json").read_text())
    seen = set()
    for case in cases:
        name, kind = case["case"], case["type"]
        if not name or name in seen or kind not in definitions:
            raise ValueError(f"Invalid fixture {name!r} for {kind!r}")
        seen.add(name)
        value = case["value"]
        if kind == "ModelListRequest" and value.get("agentId") and value.get("providerKind"):
            raise ValueError(f"{name} mixes Agent and Provider catalog scopes")
        validator = Draft7Validator({"definitions": definitions, "$ref": f"#/definitions/{kind}"})
        for error in validator.iter_errors(value):
            raise ValueError(f"{name} {error.json_path} {error.message}")
    if not seen:
        raise ValueError("Missing contract cases")
    print(f"Validated {len(seen)} SDK contract examples")
    if args.typescript:
        typecheck(cases, definitions)


if __name__ == "__main__":
    main()
