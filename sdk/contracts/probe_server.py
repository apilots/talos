"""Wire oracle for the generated positive SDK calls. No external services."""

import base64
import hashlib
import json
import re
import threading
from email.parser import BytesParser
from pathlib import Path
from urllib.parse import parse_qs, quote, unquote, urlparse
from positive import examples, pairs, probes
from wire_schema import rpc_signatures, wire_definitions


def matches(expected, actual, spec=None, defs=None, strict=False):
    """Named business cases allow only declared defaults for omitted fields."""
    if spec is not None:
        # Follow the same schema branch used to generate the input.
        if "$ref" in spec:
            return matches(expected, actual, defs[spec["$ref"].split("/")[-1]], defs, strict)
        for group in ("oneOf", "anyOf", "allOf"):
            if group in spec:
                branches = spec[group]
                if isinstance(expected, dict) and "type" in expected:
                    for branch in branches:
                        tag = branch.get("properties", {}).get("type", {})
                        if expected["type"] in tag.get("enum", []):
                            return matches(expected, actual, branch, defs, strict)
                return matches(expected, actual, branches[0], defs, strict)
    if isinstance(expected, dict):
        if not isinstance(actual, dict):
            return False
        fields = spec.get("properties", {}) if spec is not None else None
        if fields is not None:
            for k in actual.keys() - expected.keys():
                if k not in fields or (strict and "default" not in fields[k]):
                    return False
                if not matches(fields[k].get("default"), actual[k]):
                    return False
        return all(
            k in actual
            and matches(
                v, actual[k], fields.get(k, {}) if fields is not None else None, defs, strict
            )
            for k, v in expected.items()
        )
    if isinstance(expected, list):
        return (
            isinstance(actual, list)
            and len(expected) == len(actual)
            and all(
                matches(a, b, spec.get("items", {}) if spec is not None else None, defs, strict)
                for a, b in zip(expected, actual)
            )
        )
    if type(expected) in (int, float) and type(actual) in (int, float):
        return expected == actual
    return type(expected) is type(actual) and expected == actual


def route(http, params):
    def fill(match):
        value = params
        for k in match[1].split("."):
            value = value[k]
        return quote(value, safe="")

    return http["verb"], re.sub(r"\{([^}]+)\}", fill, http["path"])


def rest_input(op, http, params, target, spec, defs):
    mode = http["mode"]

    def rest(values):
        return {k: v for k, v in values.items() if "{" + k + "}" not in http["path"]}

    fields = (
        defs[spec["$ref"].split("/")[-1]].get("properties", {})
        if "$ref" in spec
        else {}
    )
    if mode == "none":
        return {}, None, {}
    if mode == "queryRest":
        return rest(params), None, {}
    if mode == "query":
        return params, None, {}
    if mode == "jsonRest":
        return {}, rest(params), {"properties": rest(fields)}
    if mode == "custom":
        if op == "agent/read":
            return {"nodeId": params["agentRef"]["nodeId"]}, None, {}
        if op == "session/activity":
            return {}, params["action"], fields["action"]
        if op == "workspace/doc/write":
            return (
                {"nodeId": params["nodeId"]},
                {
                    "content": params["content"],
                    "base_version": {"mode": "must_not_exist"}
                    if params.get("expected_version") is None
                    else {"mode": "match", "version_token": params["expected_version"]},
                },
                {},
            )
        if op == "config/update":
            return {"nodeId": params["nodeId"]}, params["value"], fields["value"]
        if op == "transfer/llmConfigWrite":
            return {"nodeId": target}, params, spec
        raise ValueError(f"Missing custom HTTP mapping for {op}")
    return {}, params, spec


def request_body(handler):
    length = int(handler.headers.get("Content-Length", 0))
    data = handler.rfile.read(length)
    if not data:
        return None
    if handler.headers.get_content_type() == "multipart/form-data":
        message = BytesParser().parsebytes(handler.headers.as_bytes() + data)
        parts = {
            part.get_param("name", header="content-disposition"): part.get_payload(
                decode=True
            )
            for part in message.get_payload()
        }
        return {
            "request": json.loads(parts["metadata"]),
            "dataBase64": base64.b64encode(parts["file"]).decode(),
        }
    return json.loads(data)


def desktop(handler, admission):
    # RFC 6455. Only the single short, masked client admission is needed.
    key = handler.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
    handler.send_response(101)
    handler.send_header("Upgrade", "websocket")
    handler.send_header("Connection", "Upgrade")
    handler.send_header(
        "Sec-WebSocket-Accept",
        base64.b64encode(hashlib.sha1(key.encode()).digest()).decode(),
    )
    handler.end_headers()
    handler.close_connection = True
    handler.connection.settimeout(5)
    opcode, length = handler.rfile.read(2)
    if opcode != 129 or not length & 128:
        raise ValueError("Expected masked WebSocket text")
    size = length & 127
    if size == 126:
        size = int.from_bytes(handler.rfile.read(2), "big")
    if size > 8192:
        raise ValueError("Invalid admission size")
    mask = handler.rfile.read(4)
    frame = bytes(x ^ mask[i % 4] for i, x in enumerate(handler.rfile.read(size)))
    if not matches(admission, json.loads(frame)):
        raise ValueError("Invalid desktop admission")


def route_key(method, path):
    return method, tuple(unquote(segment) for segment in path.split("/"))


def wire_query(fields):
    return {k: str(v).lower() if isinstance(v, bool) else str(v) for k, v in fields.items()}


class ProbeServer:
    def __init__(self, inventory, scenario):
        self.waves = []
        self.condition = threading.Condition()
        self.current = 0
        self.target = scenario["targetComputer"]
        self.ops = {}
        self.predecessors = {}
        self.replied = set()
        if "steps" in scenario:
            self.cases = {}
            for wave in scenario["steps"]:
                calls = []
                for op, params, response in wave:
                    key = f"s{len(self.cases)}"
                    calls.append({"id": key, "op": op, "params": params})
                    self.cases[key] = {"params": params, "response": response}
                    self.ops[key] = op
                # Release parallel calls in reverse declaration order. This also
                # exercises association by call identity rather than arrival index.
                for left, right in zip(calls, calls[1:]):
                    self.predecessors[left["id"]] = right["id"]
                self.waves.append(calls)
        else:
            self.cases = examples(scenario) if "examples" in scenario else probes()
        self.defs = wire_definitions()
        self.requests, _ = rpc_signatures(self.defs)
        self.requests["transfer/llmConfigWrite"] = {"$ref": "#/definitions/LlmConfig"}
        self.inventory = inventory
        self.errors = []
        self.routes = {}
        self.seen = set()
        self.wire_cases = dict(self.cases)
        if "stream/desktop" in self.cases:
            self.wire_cases["desktop/open"] = pairs()["desktop/open"]
        for key_id, case in self.wire_cases.items():
            op = self.ops.get(key_id, key_id)
            h = inventory[op]["http"]
            if h["source"] != "rpc_dispatch":
                key = route_key(*route(h, case["params"] or {}))
                if key in self.routes and self.routes[key] != op:
                    raise ValueError(f"Ambiguous HTTP sample {key}")
                self.routes[key] = op

    def prepare(self, env, folder):
        path = Path(folder) / "cases.json"
        path.write_text(
            json.dumps(self.waves or {n: c["params"] for n, c in self.cases.items()}, sort_keys=True)
        )
        self.results = Path(folder) / "results.json"
        env.update(TALOS_S3_CASES=str(path), TALOS_S3_RESULTS=str(self.results))

    def claim(self, op, rpc, body, route_id, query):
        # A response cannot unblock a sequential client pretending to be concurrent.
        with self.condition:
            if self.current >= len(self.waves):
                return None
            index = self.current
            wave = self.waves[index]
            for call in wave:
                key = call["id"]
                if key in self.seen or call["op"] != op:
                    continue
                if rpc:
                    if not matches(call["params"], body.get("params")):
                        continue
                elif route_key(*route(self.inventory[op]["http"], call["params"])) != route_id:
                    continue
                elif len(wave) > 1:
                    fields, expected, spec = rest_input(op, self.inventory[op]["http"], call["params"],
                                                   self.target, self.requests[op], self.defs)
                    if wire_query(fields) != query or not matches(expected, body, spec, self.defs):
                        continue
                self.seen.add(key)
                if all(c["id"] in self.seen for c in wave):
                    self.current += 1
                    self.condition.notify_all()
                elif not self.condition.wait_for(lambda: self.current != index, timeout=5):
                    self.errors.append(f"Missing concurrency in wave {index}")
                previous = self.predecessors.get(key)
                if previous and not self.condition.wait_for(lambda: previous in self.replied, timeout=5):
                    self.errors.append(f"Missing response for {previous}")
                return key
            return None

    def serve(self, h, state, origin_path, query, success):
        method = h.command
        body = request_body(h)
        rpc = origin_path == "/v1/app/request"
        op = (
            body.get("method")
            if rpc and isinstance(body, dict)
            else self.routes.get(route_key(method, origin_path))
        )
        key = self.claim(op, rpc, body, route_key(method, origin_path), query) if self.waves else op
        if key not in self.wire_cases:
            with self.condition:
                self.errors.append(f"Unexpected operation or route: {op} at wave {self.current}")
            return h._send(404, b"{}")
        case = self.wire_cases[key]
        params = case["params"]
        headers = dict(h.headers)
        valid = h.headers.get("Authorization") == "Bearer " + state.secret
        if op == "stream/desktop":
            grant = self.wire_cases["desktop/open"]["response"]
            if (
                "Authorization" in h.headers
                or "x-talos-computer" in h.headers
                or query != {"streamId": grant["streamId"]}
            ):
                with self.condition:
                    self.errors.append("Unexpected desktop headers or stream ID")
                return h._send(400, b"{}")
            try:
                desktop(h, {"ticket": grant["ticket"], "accessToken": state.secret})
            except (ValueError, OSError, KeyError):
                with self.condition:
                    self.errors.append("Invalid desktop admission")
                return
            with self.condition:
                self.seen.add(op)
            state.record(method, origin_path, query, headers, None, 101, False)
            h.wfile.write(b"\x82\x03\x01\x02\x03")
            return h.rfile.read(2)
        if (
            not valid
            or h.headers.get("x-talos-computer") != state.scenario["targetComputer"]
        ):
            with self.condition:
                self.errors.append(f"{op}: wrong credential or target")
        spec = self.requests.get(op, {})
        if rpc:
            expected_query, expected = {}, params
            value = body.get("params")
        else:
            expected_query, expected, spec = rest_input(
                op,
                self.inventory[op]["http"],
                params or {},
                state.scenario["targetComputer"],
                spec,
                self.defs,
            )
            value = body
        if wire_query(expected_query) != query or not matches(
            expected,
            value,
            spec,
            self.defs,
            strict="examples" in state.scenario,
        ):
            with self.condition:
                self.errors.append(f"{op}: parameter mismatch")
        if not self.waves:
            with self.condition:
                self.seen.add(op)
        state.record(method, origin_path, query, headers, body, 200, valid)
        h._send(200, success(case["response"]))
        if self.waves:
            with self.condition:
                self.replied.add(key)
                self.condition.notify_all()

    def finish(self, origin):
        results = json.loads(self.results.read_text()) if self.results.exists() else {}
        for op, case in self.cases.items():
            if op == "auth/mcpOauthCallback":
                url = urlparse(results[op] if isinstance(results.get(op), str) else "")
                expected = self.inventory[op]["http"]["path"]
                if url._replace(query="").geturl() != origin + expected or parse_qs(
                    url.query, keep_blank_values=True
                ) != {k: [v] for k, v in case["params"].items()}:
                    self.errors.append("Callback URL mismatch")
            elif (
                op not in self.seen
                or op not in results
                or not matches(case["response"], results[op])
            ):
                self.errors.append(f"{op}: missing wire call or decoded result")
