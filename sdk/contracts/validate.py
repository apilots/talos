"""Check synthetic cross-language SDK values against the repository's Gateway schema."""

import argparse
import json
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from jsonschema import Draft7Validator

from wire_schema import HERE, SCHEMA, wire_definitions


def check_methods(definitions: dict) -> None:
    def name(spec):
        return "null" if spec.get("type") == "null" else spec["$ref"].split("/")[-1]

    requests = {v["properties"]["method"]["enum"][0]: name(v["properties"]["params"])
                for v in definitions["ClientRequestParams"]["oneOf"]}
    results = {k: name(v) for k, v in definitions["GatewayRpcResults"]["properties"].items()}
    generated = HERE.parents[1] / "talos-app/ts-sdk/packages/core/src/generated"
    source = (generated / "app-protocol.ts").read_text()
    version = json.loads(re.search(r"export const PROTOCOL_VERSION = (.*?) as const", source)[1])
    rust = (SCHEMA.parents[1] / "src/version.rs").read_text()
    major, minor = re.search(r"pub const CURRENT: Self = Self \{ major: (\d+), minor: (\d+)", rust).groups()
    if version != {"major": int(major), "minor": int(minor)}:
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
    requests = {x["properties"]["params"]["$ref"].split("/")[-1]: x["properties"]["method"]["enum"][0]
                for x in definitions["ClientRequestParams"]["oneOf"] if "$ref" in x["properties"]["params"]}
    results = {v["$ref"].split("/")[-1]: k for k, v in definitions["GatewayRpcResults"]["properties"].items()
               if "$ref" in v}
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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--typescript", action="store_true")
    args = parser.parse_args()
    definitions = wire_definitions()
    check_methods(definitions)
    check_routes(definitions)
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
