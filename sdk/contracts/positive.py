"""Generate shared positive inputs and independent expected outputs from Gateway schema."""

import json
import re
from functools import lru_cache
from pathlib import Path

from wire_schema import rpc_signatures, wire_definitions

HERE = Path(__file__).resolve().parent
SCENARIO = "positive-operations"


def remaining(inventory, behavior):
    covered = {
        name for s in behavior["scenarios"] for name in s.get("positiveOperations", [])
    }
    return sorted(
        x["id"]
        for x in inventory["operations"]
        if x["profiles"]["remote_client"] == "required" and x["id"] not in covered
    )


def operations():
    return remaining(
        json.loads((HERE / "inventory.json").read_text()),
        json.loads((HERE / "behavior.json").read_text()),
    )


# Domain values that JSON Schema represents only as plain strings.
VALUES = {
    "nodeId": "computer-a",
    "computerId": "computer-a",
    "sessionId": "session/one",
    "fileId": "file/one",
    "memoryId": "memory/one",
    "directory": "/workspace/sample",
    "date": "2026-12-30",
    "dataBase64": "YWJj",
    "url": "https://example.com",
    "name": "Example",
    "messageIds": "msg-1",
    "text": "hello",
    "path": "demo.txt",
    "project_id": "project/one",
    "agentId": "agent/one",
}
FIELDS = {
    ("SubagentRef", "path"): "/root/reviewer",
    ("SubagentRef", "sessionId"): "child-a",
    ("ConfigDeleteRequest", "path"): "llm",
}
OPTIONAL = {
    "nodeId",
    "limit",
    "sessionId",
    "name",
    "text",
    "path",
    "messageId",
    "projectId",
    "modelId",
}


def sample(defs, spec, key="", depth=0, owner="", path_fields=()):
    if depth > 36:
        raise ValueError(f"Recursive required field at {owner}.{key}")
    if "$ref" in spec:
        name = spec["$ref"].split("/")[-1]
        return sample(defs, defs[name], key, depth + 1, name, path_fields)
    if "enum" in spec:
        return spec["enum"][0]
    if "const" in spec:
        return spec["const"]
    for group in ("oneOf", "anyOf", "allOf"):
        if group in spec:
            return sample(defs, spec[group][0], key, depth + 1, owner, path_fields)
    typ = spec.get("type")
    if isinstance(typ, list):
        typ = typ[0]
    if typ == "null":
        return None
    if typ == "string":
        return VALUES.get(key, key + "-a")
    if typ == "boolean":
        return True
    if typ in ("integer", "number"):
        return int(max(spec.get("minimum", 1), min(spec.get("maximum", 3), 3)))
    if typ == "array":
        return (
            [sample(defs, spec.get("items", {}), key, depth + 1)]
            if depth < 6 or spec.get("minItems")
            else []
        )
    result = {}
    for k, v in spec.get("properties", {}).items():
        if (
            k in spec.get("required", [])
            or k in path_fields
            or (depth < 2 and k in OPTIONAL)
        ):
            result[k] = FIELDS.get((owner, k), sample(defs, v, k, depth + 1))
    return result


@lru_cache(maxsize=1)
def pairs():
    defs = wire_definitions()
    requests, results = rpc_signatures(defs)
    paths = {
        op["id"]: re.findall(r"\{([^}.]+)", op.get("http", {}).get("path", ""))
        for op in json.loads((HERE / "inventory.json").read_text())["operations"]
    }
    return {
        name: {
            "params": sample(defs, req, path_fields=paths[name]),
            "response": sample(defs, results[name]),
        }
        for name, req in requests.items()
    }


def examples(scenario):
    """Use the same native operation drivers for named business examples."""
    generated = set(operations())
    cases = {}
    for op, fields in scenario["examples"].items():
        if op not in generated or op not in pairs() or not fields or fields.keys() - {"params", "response"}:
            raise ValueError(f"Invalid generated example {scenario['id']}: {op}")
        cases[op] = pairs()[op] | fields
    if not cases:
        raise ValueError(f"Empty example set {scenario['id']}")
    return cases


def validate():
    from jsonschema import Draft7Validator

    defs = wire_definitions()
    requests, results = rpc_signatures(defs)
    scenarios = json.loads((HERE / "behavior.json").read_text())["scenarios"]
    import stateful

    cases = list(pairs().items())
    for flow in stateful.flows().values():
        for wave in flow:
            cases.extend((op, dict(params=params, response=response)) for op, params, response in wave)
    for scenario in scenarios:
        if "examples" in scenario:
            cases.extend(examples(scenario).items())
    for op, case in cases:
        for field, spec in (("params", requests[op]), ("response", results[op])):
            Draft7Validator({"definitions": defs, "allOf": [spec]}).validate(
                case[field]
            )
    Draft7Validator({"definitions": defs, "$ref": "#/definitions/LlmConfig"}).validate(
        probes()["transfer/llmConfigWrite"]["params"]
    )
    print(f"Validated {len(cases)} generated RPC pairs")


def probes():
    cases = {n: pairs()[n] for n in operations() if n in pairs()}
    for op, params in {
        "transfer/llmConfigRead": {"nodeId": "computer-a"},
        "transfer/llmConfigWrite": {"model": "example-model"},
    }.items():
        cases[op] = {
            "params": params,
            "response": pairs()["config/get"]["response"],
        }
    cases["stream/desktop"] = {
        "params": pairs()["desktop/open"]["params"],
        "response": [1, 2, 3],
    }
    cases["auth/mcpOauthCallback"] = {"params": {"state": "demo", "code": "sample"}}
    if set(operations()) != set(cases) | {"transfer/appRequest"}:
        raise ValueError("New non-RPC operations need a transport probe")
    return cases
