#!/usr/bin/env python3
"""Generate deterministic native Kotlin HTTP bindings from sdk/contracts and the Rust JSON schema."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

SDK_KOTLIN_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = SDK_KOTLIN_DIR.parents[1]
CONTRACTS_DIR = REPO_ROOT / "sdk" / "contracts"
DEFAULT_OUTPUT = (
    SDK_KOTLIN_DIR
    / "src"
    / "main"
    / "kotlin"
    / "love"
    / "talos"
    / "sdk"
    / "generated"
    / "GatewayHttpBindings.kt"
)

sys.path.insert(0, str(CONTRACTS_DIR))
from wire_schema import SCHEMA, wire_definitions  # noqa: E402

VALID_VERBS = {"GET", "POST", "PUT", "PATCH", "DELETE"}
VALID_MODES = {
    "none": "NONE",
    "query": "QUERY",
    "queryRest": "QUERY_REST",
    "json": "JSON",
    "jsonRest": "JSON_REST",
}
VALID_SCOPES = {
    "none": "NONE",
    "computer": "COMPUTER",
}


def read_protocol_version() -> tuple[int, int]:
    version_rs = SCHEMA.parents[1] / "src" / "version.rs"
    match = re.search(
        r"pub const CURRENT: Self = Self \{ major: (\d+), minor: (\d+)",
        version_rs.read_text(encoding="utf-8"),
    )
    if not match:
        raise ValueError(f"Could not parse PROTOCOL_VERSION from {version_rs}")
    return int(match.group(1)), int(match.group(2))


def to_camel_case(wire: str) -> str:
    parts = re.split(r"[/_\-]", wire)
    if not parts or not parts[0]:
        raise ValueError(f"Invalid wire name: {wire!r}")
    out = parts[0]
    for part in parts[1:]:
        if part:
            out += part[0].upper() + part[1:]
    return out


def to_enum_name(wire: str) -> str:
    # Split on '/', '_', '-', and camelCase boundaries
    step1 = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", wire)
    parts = [p for p in re.split(r"[/_\-]", step1) if p]
    return "_".join(p.upper() for p in parts)


def ref_name(spec: dict) -> str:
    if spec.get("type") == "null":
        return "null"
    if "$ref" in spec:
        return spec["$ref"].split("/")[-1]
    raise ValueError(f"Unsupported schema ref: {spec!r}")


def validate_path_param(definitions: dict, def_name: str, expr: str) -> None:
    current = definitions.get(def_name)
    if not isinstance(current, dict):
        raise ValueError(f"Missing schema definition {def_name!r} for path param {expr!r}")
    for part in expr.split("."):
        props = current.get("properties", {})
        if part not in props:
            raise ValueError(f"Path param {expr!r} missing property {part!r} in {def_name!r}")
        prop = props[part]
        if "$ref" in prop:
            current = definitions[prop["$ref"].split("/")[-1]]
        elif "anyOf" in prop:
            refs = [item["$ref"].split("/")[-1] for item in prop["anyOf"] if "$ref" in item]
            current = definitions[refs[0]] if refs else prop
        else:
            current = prop


def can_default_empty_params(definitions: dict, req_type: str, scope: str) -> bool:
    if req_type == "null":
        return True
    schema = definitions.get(req_type, {})
    required = set(schema.get("required", []))
    if scope == "computer":
        required.discard("nodeId")
    return len(required) == 0


def load_validated_routes() -> tuple[tuple[int, int], list[dict], str]:
    definitions = wire_definitions()
    major, minor = read_protocol_version()

    requests = {
        variant["properties"]["method"]["enum"][0]: ref_name(variant["properties"]["params"])
        for variant in definitions["ClientRequestParams"]["oneOf"]
    }
    results = {
        wire: ref_name(spec)
        for wire, spec in definitions["GatewayRpcResults"]["properties"].items()
    }

    raw_routes = json.loads((CONTRACTS_DIR / "gateway-http.json").read_text(encoding="utf-8"))
    if not raw_routes:
        raise ValueError("sdk/contracts/gateway-http.json is empty")

    seen_wires: set[str] = set()
    seen_methods: set[str] = set()
    seen_enums: set[str] = set()
    enriched: list[dict] = []

    for row in raw_routes:
        wire = row["wire"]
        verb = row["verb"]
        path = row["path"]
        mode = row["mode"]
        scope = row["scope"]

        if wire in seen_wires:
            raise ValueError(f"Duplicate wire route: {wire!r}")
        if wire not in requests or wire not in results:
            raise ValueError(f"Route {wire!r} not found in Rust app-protocol schema")
        if verb not in VALID_VERBS:
            raise ValueError(f"Unsupported HTTP verb {verb!r} for {wire!r}")
        if mode not in VALID_MODES:
            raise ValueError(f"Unsupported HTTP mode {mode!r} for {wire!r}")
        if scope not in VALID_SCOPES:
            raise ValueError(f"Unsupported HTTP scope {scope!r} for {wire!r}")
        if not path.startswith("/v1/"):
            raise ValueError(f"Unexpected path {path!r} for {wire!r}")

        req_type = requests[wire]
        res_type = results[wire]
        path_params = re.findall(r"\{([^}]+)\}", path)
        for expr in path_params:
            if req_type == "null":
                raise ValueError(f"Null-param route {wire!r} cannot have path param {expr!r}")
            validate_path_param(definitions, req_type, expr)

        method_name = to_camel_case(wire)
        enum_name = to_enum_name(wire)
        if method_name in seen_methods:
            raise ValueError(f"Duplicate Kotlin method name {method_name!r} for {wire!r}")
        if enum_name in seen_enums:
            raise ValueError(f"Duplicate Kotlin enum name {enum_name!r} for {wire!r}")

        seen_wires.add(wire)
        seen_methods.add(method_name)
        seen_enums.add(enum_name)

        enriched.append(
            {
                "wire": wire,
                "enumName": enum_name,
                "methodName": method_name,
                "verb": verb,
                "path": path,
                "mode": VALID_MODES[mode],
                "scope": VALID_SCOPES[scope],
                "requestType": req_type,
                "resultType": res_type,
                "nullParams": req_type == "null",
                "defaultEmpty": can_default_empty_params(definitions, req_type, scope)
                and all(expr == "nodeId" and scope == "computer" for expr in path_params),
            }
        )

    canonical = json.dumps(
        {
            "protocolVersion": {"major": major, "minor": minor},
            "routes": raw_routes,
        },
        sort_keys=True,
        separators=(",", ":"),
    ).encode("utf-8")
    digest = hashlib.sha256(canonical).hexdigest()
    return (major, minor), enriched, digest


def render_kotlin(version: tuple[int, int], routes: list[dict], digest: str) -> str:
    major, minor = version
    lines = [
        "// Generated by sdk/kotlin/scripts/generate_gateway_bindings.py. DO NOT EDIT.",
        "// Source: sdk/contracts/gateway-http.json + talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json",
        "package love.talos.sdk.generated",
        "",
        "import kotlinx.serialization.json.JsonObject",
        "",
        "enum class GatewayHttpVerb { GET, POST, PUT, PATCH, DELETE }",
        "",
        "enum class GatewayHttpMode { NONE, QUERY, QUERY_REST, JSON, JSON_REST }",
        "",
        "enum class GatewayHttpScope { NONE, COMPUTER }",
        "",
        "data class GatewayHttpRoute(",
        "    val wire: String,",
        "    val methodName: String,",
        "    val verb: GatewayHttpVerb,",
        "    val path: String,",
        "    val mode: GatewayHttpMode,",
        "    val scope: GatewayHttpScope,",
        "    val requestType: String,",
        "    val resultType: String,",
        "    val nullParams: Boolean = false,",
        ")",
        "",
        "enum class GatewayOperation(val route: GatewayHttpRoute) {",
    ]

    for index, route in enumerate(routes):
        sep = ";" if index == len(routes) - 1 else ","
        null_arg = ", nullParams = true" if route["nullParams"] else ""
        lines.append(
            f'    {route["enumName"]}(GatewayHttpRoute("{route["wire"]}", "{route["methodName"]}", '
            f'GatewayHttpVerb.{route["verb"]}, "{route["path"]}", GatewayHttpMode.{route["mode"]}, '
            f'GatewayHttpScope.{route["scope"]}, "{route["requestType"]}", "{route["resultType"]}"{null_arg})){sep}'
        )

    lines.extend(
        [
            "",
            "    companion object {",
            f"        const val PROTOCOL_MAJOR: Int = {major}",
            f"        const val PROTOCOL_MINOR: Int = {minor}",
            f'        const val INVENTORY_DIGEST: String = "{digest}"',
            "        val byWire: Map<String, GatewayOperation> = entries.associateBy { it.route.wire }",
            "        fun fromWire(wire: String): GatewayOperation? = byWire[wire]",
            "    }",
            "}",
            "",
            "interface GatewayHttpBindings {",
            "    suspend fun call(",
            "        operation: GatewayOperation,",
            "        params: JsonObject? = null,",
            "        idempotencyKey: String? = null,",
            "    ): JsonObject",
            "",
            "    suspend fun call(",
            "        wire: String,",
            "        params: JsonObject? = null,",
            "        idempotencyKey: String? = null,",
            "    ): JsonObject",
            "",
        ]
    )

    for route in routes:
        method = route["methodName"]
        enum_name = route["enumName"]
        if route["nullParams"]:
            lines.append(
                f"    suspend fun {method}(): JsonObject = call(GatewayOperation.{enum_name}, null)"
            )
        elif route["defaultEmpty"]:
            lines.append(
                f"    suspend fun {method}(params: JsonObject = JsonObject(emptyMap())): JsonObject = "
                f"call(GatewayOperation.{enum_name}, params)"
            )
        else:
            lines.append(
                f"    suspend fun {method}(params: JsonObject): JsonObject = "
                f"call(GatewayOperation.{enum_name}, params)"
            )

    lines.append("}")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify checked-in generated Kotlin bindings match the current contracts and schema.",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help="Target Kotlin file path.",
    )
    args = parser.parse_args()

    version, routes, digest = load_validated_routes()
    rendered = render_kotlin(version, routes, digest)

    if args.check:
        if not args.output.exists():
            print(f"Missing generated file: {args.output}", file=sys.stderr)
            return 1
        existing = args.output.read_text(encoding="utf-8")
        if existing != rendered:
            print(
                f"Generated Kotlin bindings are out of date: {args.output}\n"
                "Run: python3 sdk/kotlin/scripts/generate_gateway_bindings.py",
                file=sys.stderr,
            )
            return 1
        print(
            f"Verified {len(routes)} Kotlin Gateway HTTP bindings "
            f"(protocol {version[0]}.{version[1]}, digest {digest[:12]})"
        )
        return 0

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(rendered, encoding="utf-8")
    print(
        f"Generated {len(routes)} Kotlin Gateway HTTP bindings -> {args.output} "
        f"(protocol {version[0]}.{version[1]}, digest {digest[:12]})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
