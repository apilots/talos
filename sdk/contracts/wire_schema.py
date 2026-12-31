import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCHEMA = HERE.parents[1] / "talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json"


def wire_definitions():
    # Schemars emits Rust names for fields of some serde camelCase variants.
    definitions = json.loads(SCHEMA.read_text())["definitions"]
    for name, mapping in json.loads((HERE / "enum-fields.json").read_text()).items():
        for variant in definitions[name]["oneOf"]:
            if "properties" in variant:
                variant["properties"] = {mapping.get(k, k): v for k, v in variant["properties"].items()}
            if "required" in variant:
                variant["required"] = [mapping.get(k, k) for k in variant["required"]]
    return definitions


def rpc_signatures(definitions):
    variants = definitions["ClientRequestParams"]["oneOf"]
    requests = {v["properties"]["method"]["enum"][0]: v["properties"]["params"] for v in variants}
    results = definitions["GatewayRpcResults"]["properties"]
    if len(requests) != len(variants) or requests.keys() != results.keys():
        raise ValueError("Duplicate or mismatched Gateway method sets")
    return requests, results


def type_name(spec):
    if spec.get("type") == "null":
        return "null"
    if "$ref" in spec:
        return spec["$ref"].split("/")[-1]
    raise ValueError(f"Unsupported schema ref: {spec!r}")


def referenced_types(node):
    if isinstance(node, dict):
        if "$ref" in node:
            yield type_name(node)
        for value in node.values():
            yield from referenced_types(value)
    elif isinstance(node, list):
        for value in node:
            yield from referenced_types(value)
