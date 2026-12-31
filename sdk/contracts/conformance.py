"""S3 executable P9 fixture server, conformance oracle, and negative controls."""

import argparse
import base64
import hashlib
import json
import os
import re
import select
import shlex
import socket
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
BEHAVIOR = json.loads((HERE / "behavior.json").read_text())
CASES = {
    case["case"]: case["value"]
    for case in json.loads((HERE / "cases.json").read_text())
}
PREVIEW_BYTES = b"Talos preview payload 0123456789abcdef"
REDACTED_HEADERS = {"authorization", "cookie", "set-cookie", "x-api-key"}
PRODUCT_PREFIXES = ("/v1/sessions/", "/v1/turns/", "/v1/file-previews", "/v1/files/")
BASE_TS = 1735560000
INITIAL_STABLE_EVENT_ID = "ev_00000000000000000000"
BUNDLE_FILES = (
    "sdk/contracts/behavior.json",
    "sdk/contracts/cases.json",
    "sdk/contracts/enum-fields.json",
    "sdk/contracts/gateway-http.json",
    "sdk/contracts/inventory.json",
    "sdk/contracts/primary-outcomes.json",
    "talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json",
)

TIMELINE_EVENT_METHODS = {
    "turnStarted": "timeline/turn/started",
    "metricsUpdated": "timeline/metrics/updated",
    "turnCompleted": "timeline/turn/completed",
}


def api_ok(data: object) -> bytes:
    return json.dumps({"status": "success", "data": data}).encode()


def api_err(code: str, message: str) -> bytes:
    payload = {
        "status": "error",
        "error": {"code": code, "message": message, "localization": None},
    }
    return json.dumps(payload).encode()


def make_metrics(model_rounds: int = 1) -> dict:
    return {
        "modelRounds": model_rounds,
        "toolCalls": 0,
        "toolSuccesses": 0,
        "toolErrors": 0,
        "durationMs": 120,
        "usage": {"input_tokens": 12, "output_tokens": 8, "total_tokens": 20},
        "context": None,
    }


def make_timeline_event(
    seq: int, session_id: str = "demo-session", turn_id: str = "demo-turn"
) -> dict:
    payload = {"type": "metricsUpdated", "data": make_metrics(seq)}
    return {
        "eventId": f"ev_{seq:020d}",
        "eventSeq": seq,
        "persistedAt": BASE_TS + seq,
        "event": {
            "type": "agent",
            "data": {
                "identity": {"sessionId": session_id, "turnId": turn_id},
                "sequence": seq,
                "occurredAt": BASE_TS + seq,
                "payload": payload,
            },
        },
    }


def sse_frame(record: dict) -> bytes:
    payload_type = record["event"]["data"]["payload"]["type"]
    event_name = TIMELINE_EVENT_METHODS[payload_type]
    encoded = json.dumps(record)
    return f"event: {event_name}\nid: {record['eventId']}\ndata: {encoded}\n\n".encode()


def make_health() -> dict:
    return {
        "status": "healthy",
        "service": "talos-connections",
        "timestamp": "2026-12-30T00:00:00Z",
        "auth_enabled": True,
        "cloud_auth_url": "https://cloud.talos.love",
    }


def make_capabilities(scenario_id: str) -> dict:
    supported = scenario_id != "unsupported-method-or-version"
    return {
        "relay": supported,
        "sessionArtifacts": supported,
        "swarm": False,
    }


def make_history(scenario_id: str) -> dict:
    history = dict(CASES["empty-history"])
    if scenario_id == "history-and-timeline-resume":
        history["lastStableEventId"] = INITIAL_STABLE_EVENT_ID
    return history


def make_timeline_active_turn(
    session_id: str, last_event_id: str, updated_at: int
) -> dict:
    return {
        "identity": {"sessionId": session_id, "turnId": "demo-turn"},
        "initialMessageId": "demo-message",
        "state": "running",
        "cancellationRequested": False,
        "lastEventId": last_event_id,
        "updatedAt": updated_at,
        "automationInput": None,
    }


def make_recovery(
    scenario_id: str, session_id: str, after_event_id: str | None, admitted: bool
) -> dict:
    rec = json.loads(json.dumps(CASES["empty-recovery"]))
    if after_event_id:
        rec["replay"]["cursorStatus"] = "current"
    if scenario_id == "history-and-timeline-resume":
        rec["activeTurn"] = make_timeline_active_turn(
            session_id, "ev_00000000000000000002", BASE_TS + 2
        )
        rec["replay"]["events"] = [
            make_timeline_event(1, session_id),
            make_timeline_event(2, session_id),
        ]
        rec["replay"]["highWaterMarkEventId"] = "ev_00000000000000000002"
        rec["replay"]["lastEventSeq"] = 2
    elif scenario_id == "write-uncertain-reconcile" and admitted:
        rec["activeTurn"] = make_timeline_active_turn(
            session_id, "ev_00000000000000000001", BASE_TS + 1
        )
        rec["replay"]["events"] = [make_timeline_event(1, session_id)]
        rec["replay"]["highWaterMarkEventId"] = "ev_00000000000000000001"
        rec["replay"]["lastEventSeq"] = 1
    return rec


def make_active_turn(
    session_id: str,
    admitted: bool,
    last_event_id: str = "ev_00000000000000000001",
    last_seq: int = 1,
) -> dict:
    active = None
    if admitted:
        active = {
            "identity": {"sessionId": session_id, "turnId": "demo-turn"},
            "initialMessageId": "demo-message",
            "state": "running",
            "cancellationRequested": False,
            "lastEventId": last_event_id,
            "lastEventSeq": last_seq,
            "lastSequence": last_seq,
            "messages": [],
            "metrics": make_metrics(1),
            "notices": [],
            "pendingInput": None,
            "pendingSteering": None,
            "updatedAt": BASE_TS + last_seq,
            "automationInput": None,
        }
    return {
        "activeTurn": active,
        "historyGeneration": 3,
        "lastCompletedEventSeq": 0,
        "latestEventId": last_event_id if admitted else None,
    }


def make_file_read(file_id: str, entry_path: str) -> dict:
    return {
        "file": {
            "fileId": file_id,
            "originalFilename": entry_path,
            "mimeType": "text/plain",
            "sizeBytes": len(PREVIEW_BYTES),
            "scope": {"type": "personal"},
            "tags": [],
            "metadata": {},
            "createdAt": BASE_TS,
            "updatedAt": BASE_TS,
        }
    }


def make_preview_metadata(entry_path: str) -> dict:
    return {
        "name": entry_path,
        "mimeType": "text/plain",
        "sizeBytes": len(PREVIEW_BYTES),
    }


def make_preview_descriptor(preview_id: str, entry_path: str) -> dict:
    return {
        "previewId": preview_id,
        "entryPath": entry_path,
        "resourceBaseUrl": None,
        "document": None,
        "expiresAt": 1893456000,
        "metadata": make_preview_metadata(entry_path),
    }


def make_preview_content(entry_path: str, offset: int, limit: int) -> dict:
    chunk = PREVIEW_BYTES[offset : offset + limit]
    return {
        "offset": offset,
        "dataBase64": base64.b64encode(chunk).decode(),
        "metadata": make_preview_metadata(entry_path),
    }


def redact(text: str, secret: str) -> str:
    return text.replace(secret, "[REDACTED]") if secret else text


def sanitize_value(value: object, secret: str) -> object:
    if isinstance(value, str):
        return redact(value, secret)
    if isinstance(value, list):
        return [sanitize_value(item, secret) for item in value]
    if isinstance(value, dict):
        return {
            redact(str(k), secret): sanitize_value(v, secret)
            for k, v in value.items()
        }
    return value


class FixtureState:
    def __init__(
        self, scenario: dict, secret: str, allow_rust_rpc: bool = False
    ) -> None:
        self.scenario = scenario
        self.secret = secret
        self.allow_rust_rpc = allow_rust_rpc
        self.lock = threading.Lock()
        self.trace: list[dict] = []
        self.logged_out = False
        self.logout_event = threading.Event()
        self.late_event_attempted = False
        self.sse_active = False
        self.sse_disconnected = False
        self.sse_done = threading.Event()
        self.sse_done.set()
        self.sse_count = 0
        self.start_count = 0
        self.admitted_req_id: str | None = None
        self.preview_closed = threading.Event()
        self.preview_started_path: Path | None = None
        self.preview_abort_event = threading.Event()
        self.preview_read_done = threading.Event()
        self.preview_read_done.set()
        self.preview_read_in_flight = 0
        self.preview_cancel_observed = False

    def record(
        self,
        method: str,
        path: str,
        query: dict,
        headers: dict,
        body: object,
        status: int,
        auth_ok: bool,
    ) -> None:
        safe_headers = {
            k.lower(): (
                "[REDACTED]" if k.lower() in REDACTED_HEADERS else redact(v, self.secret)
            )
            for k, v in headers.items()
        }
        is_logout = path == "/v1/auth/logout" or (
            self.allow_rust_rpc
            and method == "POST"
            and path == "/v1/app/request"
            and isinstance(body, dict)
            and body.get("method") == "auth/logout"
        )
        entry = {
            "method": method,
            "path": redact(path, self.secret),
            "query": sanitize_value(query, self.secret),
            "computer": safe_headers.get("x-talos-computer"),
            "headers": safe_headers,
            "body": sanitize_value(body, self.secret),
            "status": status,
            "authValid": auth_ok,
            "afterLogout": self.logged_out and not is_logout,
        }
        with self.lock:
            self.trace.append(entry)


class _FastServer(ThreadingHTTPServer):
    daemon_threads = True


def start_fixture_server(state: FixtureState) -> tuple[ThreadingHTTPServer, str]:
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt, *args):
            return

        def _read_json(self):
            length = int(self.headers.get("Content-Length", "0") or "0")
            raw = self.rfile.read(length) if length > 0 else b""
            if not raw:
                return None
            try:
                return json.loads(raw.decode())
            except Exception:
                return {"_raw": raw.decode(errors="replace")}

        def _send(
            self,
            status: int,
            body: bytes,
            content_type: str = "application/json",
            extra: dict | None = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            for key, val in (extra or {}).items():
                self.send_header(key, val)
            self.end_headers()
            self.wfile.write(body)

        def _client_disconnected(self) -> bool:
            try:
                ready, _, _ = select.select([self.connection], [], [], 0.02)
                if not ready:
                    return False
                peek = self.connection.recv(1, socket.MSG_PEEK)
                return peek == b""
            except OSError:
                return True

        def _hold_preview_read(
            self, method: str, path: str, query: dict, body: object
        ) -> bool:
            with state.lock:
                state.preview_read_in_flight += 1
                state.preview_read_done.clear()
                if state.preview_started_path is not None:
                    state.preview_started_path.touch()
            aborted = False
            try:
                deadline = time.monotonic() + 2.0
                while time.monotonic() < deadline and not state.preview_closed.is_set():
                    if self._client_disconnected():
                        aborted = True
                        break
            finally:
                with state.lock:
                    state.preview_read_in_flight -= 1
                    if aborted:
                        state.preview_cancel_observed = True
                        state.preview_abort_event.set()
                    if state.preview_read_in_flight == 0:
                        state.preview_read_done.set()
            if aborted:
                state.record(method, path, query, dict(self.headers), body, 499, True)
                self.close_connection = True
                return True
            if state.preview_closed.is_set():
                state.record(method, path, query, dict(self.headers), body, 410, True)
                self._send(410, api_err("resourceExpired", "Preview closed while read was in flight"))
                return True
            return False

        def _stream_sse(self, sid: str, sess: str, query: dict) -> None:
            with state.lock:
                state.sse_count += 1
                attempt = state.sse_count
                if sid == "target-isolation-and-logout":
                    state.sse_active = True
                    state.sse_done.clear()
            state.record("GET", urlparse(self.path).path, query, dict(self.headers), None, 200, True)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("x-accel-buffering", "no")
            self.send_header("Connection", "close")
            self.end_headers()
            try:
                if sid == "target-isolation-and-logout":
                    self.wfile.write(sse_frame(make_timeline_event(1, sess)))
                    self.wfile.flush()
                    disconnected = False
                    deadline = time.monotonic() + 1.5
                    while time.monotonic() < deadline and not state.logout_event.is_set():
                        if self._client_disconnected():
                            disconnected = True
                            break
                    if disconnected:
                        with state.lock:
                            state.sse_disconnected = True
                        state.logout_event.wait(0.5)
                    elif state.logout_event.is_set():
                        # Bound wait while POST /v1/auth/logout is still blocked on sse_done,
                        # so concurrent client cancellation (not process exit) is observed.
                        grace = time.monotonic() + 0.25
                        while time.monotonic() < grace:
                            if self._client_disconnected():
                                disconnected = True
                                break
                    if state.logout_event.is_set():
                        with state.lock:
                            state.late_event_attempted = True
                        try:
                            self.wfile.write(sse_frame(make_timeline_event(99, sess)))
                            self.wfile.flush()
                        except (BrokenPipeError, ConnectionResetError, OSError):
                            disconnected = True
                    if disconnected:
                        with state.lock:
                            state.sse_disconnected = True
                elif sid == "history-and-timeline-resume":
                    after = query.get("after_event_id")
                    if attempt == 1 and after in (None, "", INITIAL_STABLE_EVENT_ID):
                        self.wfile.write(sse_frame(make_timeline_event(1, sess)))
                        self.wfile.flush()
                    elif after == "ev_00000000000000000002":
                        self.wfile.write(sse_frame(make_timeline_event(3, sess)))
                        self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError, OSError):
                pass
            finally:
                if sid == "target-isolation-and-logout":
                    state.sse_done.set()
            self.close_connection = True

        def _logout(self) -> None:
            with state.lock:
                state.logged_out = True
                wait_sse = state.sse_active
            state.logout_event.set()
            if wait_sse:
                # Wait for SSE handler completion BEFORE responding so process-exit FIN
                # cannot be mistaken for logout-time SSE cancellation.
                state.sse_done.wait(0.6)

        def _handle_rust_rpc(
            self,
            path: str,
            query: dict,
            body: object,
            auth: str,
            auth_ok: bool,
            sid: str,
            sess: str,
        ) -> None:
            if query:
                state.record("POST", path, query, dict(self.headers), body, 400, auth_ok)
                return self._send(400, api_err("invalidRequest", "Unexpected query parameters on /v1/app/request"))
            if (
                not isinstance(body, dict)
                or set(body.keys()) != {"method", "params"}
                or not isinstance(body.get("method"), str)
                or not isinstance(body.get("params"), dict)
            ):
                state.record("POST", path, query, dict(self.headers), body, 400, auth_ok)
                return self._send(400, api_err("invalidRequest", "Malformed Rust RPC envelope"))
            rpc_method = body["method"]
            params = body["params"]
            if rpc_method == "auth/logout":
                valid_logout = auth == f"Bearer {state.secret}"
                if not valid_logout:
                    state.record("POST", path, query, dict(self.headers), body, 401, False)
                    return self._send(401, api_err("unauthenticated", "Invalid or missing logout credential"))
                if params != {}:
                    state.record("POST", path, query, dict(self.headers), body, 400, True)
                    return self._send(400, api_err("invalidRequest", "auth/logout takes empty params"))
                self._logout()
                state.record("POST", path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok({"success": True}))
            if not auth_ok:
                state.record("POST", path, query, dict(self.headers), body, 401, False)
                return self._send(401, api_err("unauthenticated", "Invalid or revoked credential"))
            computer = self.headers.get("x-talos-computer")
            if not computer:
                state.record("POST", path, query, dict(self.headers), body, 400, True)
                return self._send(400, api_err("invalidRequest", "Missing x-talos-computer header"))
            if rpc_method == "session/history":
                if params.get("sessionId") != sess:
                    state.record("POST", path, query, dict(self.headers), body, 400, True)
                    return self._send(400, api_err("invalidRequest", "Mismatched or missing sessionId"))
                state.record("POST", path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(make_history(sid)))
            if rpc_method == "timeline/recover":
                after_id = params.get("afterEventId")
                if params.get("sessionId") != sess or (after_id is not None and not isinstance(after_id, str)):
                    state.record("POST", path, query, dict(self.headers), body, 400, True)
                    return self._send(400, api_err("invalidRequest", "Invalid timeline/recover params"))
                rec = make_recovery(sid, sess, after_id, state.start_count >= 1)
                state.record("POST", path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(rec))
            if rpc_method == "session/active_turn":
                if params.get("sessionId") != sess:
                    state.record("POST", path, query, dict(self.headers), body, 400, True)
                    return self._send(400, api_err("invalidRequest", "Mismatched or missing sessionId"))
                if sid in ("history-and-timeline-resume", "target-isolation-and-logout"):
                    resp = make_active_turn(sess, True, INITIAL_STABLE_EVENT_ID, 0)
                else:
                    resp = make_active_turn(sess, state.start_count >= 1)
                state.record("POST", path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(resp))
            if rpc_method == "turn/retry":
                state.record("POST", path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(CASES["accepted-is-not-completed"]))
            if rpc_method == "turn/start":
                req_id = params.get("clientRequestId")
                node_id = params.get("nodeId")
                if (
                    params.get("sessionId") != sess
                    or not isinstance(req_id, str)
                    or not req_id
                    or not isinstance(params.get("input"), dict)
                    or (node_id is not None and node_id != computer)
                ):
                    state.record("POST", path, query, dict(self.headers), body, 400, True)
                    return self._send(400, api_err("invalidRequest", "Invalid turn/start params or target binding"))
                with state.lock:
                    state.start_count += 1
                    state.admitted_req_id = req_id
                if sid == "write-uncertain-reconcile":
                    state.record("POST", path, query, dict(self.headers), body, 0, True)
                    self.close_connection = True
                    try:
                        self.connection.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
                    return
                state.record("POST", path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(CASES["accepted-is-not-completed"]))
            state.record("POST", path, query, dict(self.headers), body, 404, True)
            return self._send(404, api_err("resourceNotFound", f"Unmatched RPC method {rpc_method}"))

        def _handle(self, method: str) -> None:
            parsed = urlparse(self.path)
            path = parsed.path
            query = {k: v[0] for k, v in parse_qs(parsed.query).items()}
            body = self._read_json() if method in ("POST", "PUT", "PATCH") else None
            auth = self.headers.get("Authorization", "")
            auth_ok = (auth == f"Bearer {state.secret}") and not state.logged_out
            sid = state.scenario["id"]
            sess = state.scenario["sessionId"]
            preview_id = state.scenario.get("previewId", "demo-preview-1")
            entry_path = state.scenario.get("entryPath", "report.txt")

            if state.allow_rust_rpc and path == "/v1/app/request" and method == "POST":
                return self._handle_rust_rpc(path, query, body, auth, auth_ok, sid, sess)

            if path == "/health" and method == "GET":
                state.record(method, path, query, dict(self.headers), body, 200, auth_ok)
                return self._send(200, json.dumps(make_health()).encode())

            if path == "/v1/capabilities" and method == "GET":
                state.record(method, path, query, dict(self.headers), body, 200, auth_ok)
                return self._send(200, api_ok(make_capabilities(sid)))

            if path == "/v1/auth/logout" and method == "POST":
                valid_logout = auth == f"Bearer {state.secret}"
                if not valid_logout:
                    state.record(method, path, query, dict(self.headers), body, 401, False)
                    return self._send(401, api_err("unauthenticated", "Invalid or missing logout credential"))
                self._logout()
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok({"success": True}))

            if not auth_ok:
                state.record(method, path, query, dict(self.headers), body, 401, False)
                return self._send(401, api_err("unauthenticated", "Invalid or revoked credential"))

            if path == f"/v1/sessions/{sess}/history" and method == "GET":
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(make_history(sid)))

            if path == f"/v1/sessions/{sess}/events" and method == "GET":
                return self._stream_sse(sid, sess, query)

            if path == f"/v1/sessions/{sess}/timeline/recovery" and method == "GET":
                rec = make_recovery(sid, sess, query.get("after_event_id"), state.start_count >= 1)
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(rec))

            if path == f"/v1/sessions/{sess}/active-turn" and method == "GET":
                if sid in ("history-and-timeline-resume", "target-isolation-and-logout"):
                    resp = make_active_turn(sess, True, INITIAL_STABLE_EVENT_ID, 0)
                else:
                    resp = make_active_turn(sess, state.start_count >= 1)
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(resp))

            if path.startswith("/v1/files/") and path.count("/") == 3 and method == "GET":
                file_id = path.rsplit("/", 1)[-1]
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(make_file_read(file_id, entry_path)))

            if path == "/v1/turns/retry" and method == "POST":
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(CASES["accepted-is-not-completed"]))

            if path == "/v1/turns/start" and method == "POST":
                with state.lock:
                    state.start_count += 1
                    if isinstance(body, dict):
                        state.admitted_req_id = body.get("clientRequestId") or self.headers.get("Idempotency-Key")
                if sid == "write-uncertain-reconcile":
                    state.record(method, path, query, dict(self.headers), body, 0, True)
                    self.close_connection = True
                    try:
                        self.connection.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
                    return
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(CASES["accepted-is-not-completed"]))

            if path == "/v1/file-previews" and method == "POST":
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(make_preview_descriptor(preview_id, entry_path)))

            if path == "/v1/file-previews/read" and method == "POST":
                off = int((body or {}).get("offset", 0))
                lim = int((body or {}).get("limit", len(PREVIEW_BYTES)))
                if sid == "preview-cancel-and-range" and off == 0 and lim > 16:
                    lim = 16
                if sid == "preview-cancel-and-range" and off > 0:
                    if self._hold_preview_read(method, path, query, body):
                        return
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok(make_preview_content(entry_path, off, lim)))

            if path.startswith("/v1/file-previews/resources/") and method == "GET":
                rng = self.headers.get("Range", "")
                if rng.startswith("bytes="):
                    start_s, end_s = rng[6:].split("-", 1)
                    start = int(start_s or 0)
                    end = int(end_s) if end_s else len(PREVIEW_BYTES) - 1
                    if sid == "preview-cancel-and-range" and start > 0:
                        if self._hold_preview_read(method, path, query, body):
                            return
                    chunk = PREVIEW_BYTES[start : end + 1]
                    hdrs = {
                        "Accept-Ranges": "bytes",
                        "Content-Range": f"bytes {start}-{start + len(chunk) - 1}/{len(PREVIEW_BYTES)}",
                    }
                    state.record(method, path, query, dict(self.headers), body, 206, True)
                    return self._send(206, chunk, "text/plain", hdrs)
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, PREVIEW_BYTES, "text/plain", {"Accept-Ranges": "bytes"})

            if path == "/v1/file-previews/close" and method == "POST":
                if not state.preview_abort_event.is_set():
                    # Allow an in-flight client abort FIN on the read socket (even if its
                    # handler thread is still parsing the request) to be observed before
                    # releasing the blocked read with 410.
                    state.preview_abort_event.wait(0.25)
                state.preview_closed.set()
                state.preview_read_done.wait(0.25)
                state.record(method, path, query, dict(self.headers), body, 200, True)
                return self._send(200, api_ok({"closed": True}))

            state.record(method, path, query, dict(self.headers), body, 404, True)
            return self._send(404, api_err("resourceNotFound", f"Unmatched path {path}"))

        def do_GET(self):
            self._handle("GET")

        def do_POST(self):
            self._handle("POST")

    server = _FastServer(("127.0.0.1", 0), Handler)
    threading.Thread(
        target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
    ).start()
    host, port = server.server_address
    return server, f"http://{host}:{port}"


# Native checkService APIs expose unavailable when the Gateway omits relay.
UNSUPPORTED_CODES = {"unsupported_capability", "unavailable", "UNAVAILABLE"}


def _is_rust_rpc(req: dict, rpc_method: str, allow_rust_rpc: bool) -> bool:
    return (
        allow_rust_rpc
        and req["method"] == "POST"
        and req["path"] == "/v1/app/request"
        and not req["query"]
        and isinstance(req["body"], dict)
        and set(req["body"].keys()) == {"method", "params"}
        and req["body"].get("method") == rpc_method
        and isinstance(req["body"].get("params"), dict)
    )


def evaluate(
    scenario: dict,
    trace: list[dict],
    result: dict,
    leaked: bool,
    state: FixtureState | None = None,
    allow_rust_rpc: bool = False,
) -> list[str]:
    errs: list[str] = []
    sid = scenario["id"]
    sess = scenario["sessionId"]
    target = scenario["targetComputer"]
    if leaked:
        errs.append("Synthetic credential leaked in adapter output")
    if result.get("status") == "unavailable":
        errs.append("Unavailable stub is forbidden for required S3 scenario")

    product = [
        r
        for r in trace
        if r["path"].startswith(PRODUCT_PREFIXES)
        or (
            r["path"] == "/v1/app/request"
            and not _is_rust_rpc(r, "auth/logout", allow_rust_rpc)
        )
    ]
    for req in product:
        if req["computer"] != target:
            errs.append(
                f"Wrong or missing x-talos-computer on {req['method']} {req['path']}: "
                f"{req['computer']!r} != {target!r}"
            )

    if sid == "target-isolation-and-logout":
        if result.get("status") != "ok":
            errs.append(f"Expected status ok, got {result.get('status')!r}")
        has_history = any(
            (r["path"] == f"/v1/sessions/{sess}/history" and r["method"] == "GET" and r["status"] == 200)
            or (
                _is_rust_rpc(r, "session/history", allow_rust_rpc)
                and r["body"]["params"].get("sessionId") == sess
                and r["status"] == 200
            )
            for r in product
        )
        if not has_history:
            errs.append("Missing scoped GET /history")
        if not any(
            r["path"] == f"/v1/sessions/{sess}/events"
            and r["method"] == "GET"
            and "text/event-stream" in r["headers"].get("accept", "")
            for r in product
        ):
            errs.append("Missing scoped SSE GET /events with Accept: text/event-stream")
        logouts = [
            r
            for r in trace
            if (r["path"] == "/v1/auth/logout" and r["method"] == "POST")
            or _is_rust_rpc(r, "auth/logout", allow_rust_rpc)
        ]
        if not logouts:
            errs.append("Missing POST /v1/auth/logout")
        elif not any(r["authValid"] and r["status"] == 200 for r in logouts):
            errs.append("POST /v1/auth/logout missing valid bearer credential")
        if any(r["afterLogout"] for r in product):
            errs.append("Forbidden product request dispatched after logout")
        if state is not None and not state.late_event_attempted:
            errs.append("Server never attempted post-logout late event on SSE stream")
        if state is not None and not state.sse_disconnected:
            errs.append("Client did not disconnect SSE stream on logout")
        if result.get("lateReplyDiscarded") is not True:
            errs.append("Adapter did not confirm late pre-logout reply was discarded")

    elif sid == "history-and-timeline-resume":
        if result.get("status") != "ok":
            errs.append(f"Expected status ok, got {result.get('status')!r}")
        has_history = any(
            (r["path"] == f"/v1/sessions/{sess}/history" and r["method"] == "GET" and r["status"] == 200)
            or (
                _is_rust_rpc(r, "session/history", allow_rust_rpc)
                and r["body"]["params"].get("sessionId") == sess
                and r["status"] == 200
            )
            for r in product
        )
        if not has_history:
            errs.append("Missing GET /history")
        has_recovery = any(
            (
                r["path"] == f"/v1/sessions/{sess}/timeline/recovery"
                and r["method"] == "GET"
                and r["query"].get("after_event_id") == "ev_00000000000000000001"
                and r["status"] == 200
            )
            or (
                _is_rust_rpc(r, "timeline/recover", allow_rust_rpc)
                and r["body"]["params"].get("sessionId") == sess
                and r["body"]["params"].get("afterEventId") == "ev_00000000000000000001"
                and r["status"] == 200
            )
            for r in product
        )
        if not has_recovery:
            errs.append("Missing recovery call with after_event_id=ev_00000000000000000001")
        if not any(
            r["path"] == f"/v1/sessions/{sess}/events"
            and r["method"] == "GET"
            and r["query"].get("after_event_id") == "ev_00000000000000000002"
            and (not allow_rust_rpc or "text/event-stream" in r["headers"].get("accept", ""))
            for r in product
        ):
            errs.append("Missing resumed SSE with after_event_id=ev_00000000000000000002")
        if result.get("receivedEventIds") != scenario["expectedEventIds"]:
            errs.append(
                f"Event sequence mismatch: {result.get('receivedEventIds')!r} "
                f"!= {scenario['expectedEventIds']!r}"
            )

    elif sid == "retry-admission":
        expected = CASES["retry-user-message"]
        retry_key = f"retry_{expected['clientMessageId']}_{expected['retryOfMessageId']}"
        if len(product) != 1:
            errs.append("Expected one retry dispatch")
        elif _is_rust_rpc(product[0], "turn/retry", allow_rust_rpc):
            if product[0]["body"]["params"] != expected:
                errs.append("Unexpected retry parameters")
        elif (product[0]["method"] != "POST" or product[0]["path"] != "/v1/turns/retry"
              or product[0]["body"] != expected or product[0]["headers"].get("idempotency-key") != retry_key):
            errs.append("Unexpected retry request or idempotency key")
        if result.get("status") != "ok" or result.get("admittedTurnId") != CASES["accepted-is-not-completed"]["turnId"]:
            errs.append("Expected accepted retry turn ID")

    elif sid == "write-uncertain-reconcile":
        if result.get("status") != "ok":
            errs.append(f"Expected status ok, got {result.get('status')!r}")
        starts = [
            r
            for r in product
            if (r["path"] == "/v1/turns/start" and r["method"] == "POST")
            or _is_rust_rpc(r, "turn/start", allow_rust_rpc)
        ]
        if len(starts) != 1:
            errs.append(f"Expected exactly 1 POST /v1/turns/start, observed {len(starts)}")
        else:
            start_req = starts[0]
            if _is_rust_rpc(start_req, "turn/start", allow_rust_rpc):
                p = start_req["body"]["params"]
                if (
                    p.get("sessionId") != sess
                    or not p.get("clientRequestId")
                    or p.get("nodeId") not in (None, target)
                    or start_req["status"] != 0
                ):
                    errs.append("POST /v1/app/request turn/start invalid params or target binding")
            elif not (isinstance(start_req["body"], dict) and start_req["body"].get("clientRequestId")):
                errs.append("POST /v1/turns/start missing clientRequestId")
        has_reconcile = any(
            (
                r["path"] in (f"/v1/sessions/{sess}/active-turn", f"/v1/sessions/{sess}/timeline/recovery")
                and r["method"] == "GET"
                and r["status"] == 200
            )
            or (
                (
                    _is_rust_rpc(r, "session/active_turn", allow_rust_rpc)
                    or _is_rust_rpc(r, "timeline/recover", allow_rust_rpc)
                )
                and r["body"]["params"].get("sessionId") == sess
                and r["status"] == 200
            )
            for r in product
        )
        if not has_reconcile:
            errs.append(
                "Missing reconciliation read (/active-turn or /timeline/recovery) after lost write response"
            )
        if (
            result.get("writeUncertain") is not True
            or result.get("reconciledTurnId") != scenario["expectedTurnId"]
        ):
            errs.append("Adapter did not expose write uncertainty and reconciledTurnId")

    elif sid == "preview-cancel-and-range":
        if result.get("status") != "ok":
            errs.append(f"Expected status ok, got {result.get('status')!r}")
        if not any(r["path"] == "/v1/file-previews" and r["method"] == "POST" for r in product):
            errs.append("Missing POST /v1/file-previews")
        if not any(
            r["path"] == "/v1/file-previews/read"
            or r["path"].startswith("/v1/file-previews/resources/")
            for r in product
        ):
            errs.append("Missing preview read/resource request")
        if state is not None and not state.preview_cancel_observed:
            errs.append("Server did not observe client-side abort of in-flight preview read")
        closes = [
            r for r in product if r["path"] == "/v1/file-previews/close" and r["method"] == "POST"
        ]
        if not closes or (closes[0]["body"] or {}).get("previewId") != scenario["previewId"]:
            errs.append("Missing POST /v1/file-previews/close with matching previewId after cancel")
        if result.get("previewClosed") is not True:
            errs.append("Adapter did not confirm previewClosed")

    elif sid in ("supported-relay-discovery", "unsupported-method-or-version"):
        if not any(r["path"] == "/v1/capabilities" and r["method"] == "GET" and r["status"] == 200 for r in trace):
            errs.append("Missing GET /v1/capabilities")
        if product:
            errs.append(
                f"Unexpected product dispatch during capability discovery: {[r['path'] for r in product]}"
            )
        code = result.get("errorCode")
        if sid == "supported-relay-discovery":
            if result.get("status") != "ok":
                errs.append("Expected successful relay discovery")
        elif result.get("status") != "error" or code not in UNSUPPORTED_CODES:
            errs.append(
                f"Adapter must return status='error' with documented errorCode before dispatch (got {code!r})"
            )

    return errs


def run_scenario(
    adapter_cmd: list[str],
    scenario: dict,
    timeout_s: float,
    allow_rust_rpc: bool = False,
) -> dict:
    secret = f"talos-test-token-synthetic-{scenario['id']}"
    state = FixtureState(scenario, secret, allow_rust_rpc=allow_rust_rpc)
    server, origin = start_fixture_server(state)
    payload = {
        "targetComputer": scenario["targetComputer"],
        "alternateComputer": scenario.get("alternateComputer"),
        "sessionId": scenario["sessionId"],
        "previewId": scenario.get("previewId"),
        "entryPath": scenario.get("entryPath"),
        "bearerToken": secret,
        "casePayloads": {ref: CASES[ref] for ref in scenario.get("caseRefs", [])},
    }
    env = {
        **os.environ,
        "TALOS_S3_ORIGIN": origin,
        "TALOS_S3_SCENARIO": scenario["id"],
        "TALOS_S3_INPUT": json.dumps(payload),
        "TALOS_S3_TIMEOUT_MS": str(int(timeout_s * 1000)),
    }
    try:
        # Let the adapter wait for the second read to reach the server. Never
        # infer cancellation from the signal. The fixture must observe a FIN.
        with tempfile.TemporaryDirectory(prefix="talos-s3-") as signals:
            state.preview_started_path = Path(signals) / "read-started"
            env["TALOS_S3_READ_STARTED"] = str(state.preview_started_path)
            proc = subprocess.run(
                adapter_cmd, env=env, capture_output=True, text=True, timeout=timeout_s
            )
        state.sse_done.wait(0.5)
        state.preview_read_done.wait(0.5)
        leaked = secret in proc.stdout or secret in proc.stderr
        try:
            result = json.loads(proc.stdout.strip() or "{}")
        except json.JSONDecodeError:
            result = {"status": "error", "parseError": redact(proc.stdout[:200], secret)}
        errors = evaluate(
            scenario,
            state.trace,
            result,
            leaked,
            state,
            allow_rust_rpc=allow_rust_rpc,
        )
        if proc.returncode != 0:
            errors.append(f"Adapter exited with code {proc.returncode}")
        return {
            "scenario": scenario["id"],
            "passed": not errors,
            "errors": [redact(e, secret) for e in errors],
            "traceCount": len(state.trace),
            "trace": sanitize_value(state.trace, secret),
        }
    except subprocess.TimeoutExpired:
        return {
            "scenario": scenario["id"],
            "passed": False,
            "errors": [f"Adapter timed out after {timeout_s}s"],
            "traceCount": len(state.trace),
            "trace": sanitize_value(state.trace, secret),
        }
    finally:
        server.shutdown()
        server.server_close()


def validate_fixture_schemas() -> None:
    sys.path.insert(0, str(HERE))
    from jsonschema import Draft7Validator
    from wire_schema import wire_definitions

    defs = wire_definitions()
    samples = [
        ("ServerCapabilities", make_capabilities("target-isolation-and-logout")),
        ("ServerCapabilities", make_capabilities("unsupported-method-or-version")),
        ("AuthLogoutResponse", {"success": True}),
        ("SessionHistoryResponse", make_history("target-isolation-and-logout")),
        ("SessionHistoryResponse", make_history("history-and-timeline-resume")),
        ("RecoverTimelineResponse", make_recovery("history-and-timeline-resume", "demo-session", "ev_00000000000000000001", False)),
        ("RecoverTimelineResponse", make_recovery("write-uncertain-reconcile", "demo-session", None, True)),
        ("SessionActiveTurnResponse", make_active_turn("demo-session", True)),
        ("SessionActiveTurnResponse", make_active_turn("demo-session", True, INITIAL_STABLE_EVENT_ID, 0)),
        ("SessionActiveTurnResponse", make_active_turn("demo-session", False)),
        ("FileReadResponse", make_file_read("demo-file", "report.txt")),
        ("StartTurnResponse", CASES["accepted-is-not-completed"]),
        ("FilePreviewDescriptor", make_preview_descriptor("demo-preview-1", "report.txt")),
        ("FilePreviewContent", make_preview_content("report.txt", 0, 16)),
        ("FilePreviewCloseResponse", {"closed": True}),
        ("ApiError", {"code": "unauthenticated", "message": "Invalid or revoked credential", "localization": None}),
        ("ApiError", {"code": "resourceNotFound", "message": "Unmatched path /v1/missing", "localization": None}),
    ]
    for seq in (1, 2, 3, 99):
        samples.append(("TimelineEvent", make_timeline_event(seq)))

    for type_name, value in samples:
        validator = Draft7Validator({"definitions": defs, "$ref": f"#/definitions/{type_name}"})
        errs = [f"{e.json_path}: {e.message}" for e in validator.iter_errors(value)]
        if errs:
            raise ValueError(f"Fixture schema violation for {type_name}: {errs}")
    print(f"[SCHEMA PASS] Validated {len(samples)} fixture responses and TimelineEvents against wire_schema")


SELF_TEST_DRIVER = r"""
import json, os, sys, time, urllib.error, urllib.request
mode = sys.argv[1]
origin = os.environ["TALOS_S3_ORIGIN"]
sid = os.environ["TALOS_S3_SCENARIO"]
inp = json.loads(os.environ["TALOS_S3_INPUT"])
tok, comp, sess = inp["bearerToken"], inp["targetComputer"], inp["sessionId"]

def req(method, path, body=None, hdrs=None):
    headers = {"Authorization": f"Bearer {tok}", "x-talos-computer": comp, **(hdrs or {})}
    data = json.dumps(body).encode() if body is not None else None
    if data is not None:
        headers["Content-Type"] = "application/json"
    r = urllib.request.Request(origin + path, data=data, headers=headers, method=method)
    with urllib.request.urlopen(r, timeout=2) as resp:
        return resp.status, resp.read()

if mode == "hang":
    time.sleep(5)
if mode == "unavailable":
    print(json.dumps({"status": "unavailable"}))
    sys.exit(0)
if sid == "target-isolation-and-logout":
    import http.client, threading
    from urllib.parse import urlparse
    c = inp["alternateComputer"] if mode == "wrong-target" else comp
    q = f"?probe={tok}" if mode == "secret-in-wire" else ""
    req("GET", f"/v1/sessions/{sess}/history{q}", hdrs={"x-talos-computer": c, "X-Trace-Note": tok if mode == "secret-in-wire" else "ok"})
    u = urlparse(origin)
    ev1_seen = threading.Event()
    sse_conn = http.client.HTTPConnection(u.hostname, u.port, timeout=2)
    def _run_sse():
        try:
            sse_conn.request("GET", f"/v1/sessions/{sess}/events", headers={"Authorization": f"Bearer {tok}", "x-talos-computer": c, "Accept": "text/event-stream"})
            resp = sse_conn.getresponse()
            while True:
                line = resp.readline()
                if not line:
                    break
                if line.startswith(b"data:"):
                    ev1_seen.set()
                    if mode in ("sse-stays-open", "sse-leaky-immediate-exit"):
                        # The HTTPResponse owns the socket for Connection: close.
                        # Keep it alive until the server finishes the logout check.
                        resp.read()
                    else:
                        resp.close()
                        sse_conn.close()
                    return
        except Exception:
            ev1_seen.set()
    sse_t = threading.Thread(target=_run_sse, daemon=True)
    sse_t.start()
    ev1_seen.wait(1.0)
    if mode == "no-auth-logout":
        try:
            r = urllib.request.Request(origin + "/v1/auth/logout", data=b"{}", headers={"Content-Type": "application/json"}, method="POST")
            urllib.request.urlopen(r, timeout=2)
        except urllib.error.HTTPError:
            pass
    else:
        req("POST", "/v1/auth/logout", {"note": tok} if mode == "secret-in-wire" else {})
    if mode == "sse-leaky-immediate-exit":
        print(json.dumps({"status": "ok", "lateReplyDiscarded": True}), flush=True)
        os._exit(0)
    sse_t.join(timeout=1.0)
    if mode != "sse-stays-open":
        sse_conn.close()
    if mode == "post-logout":
        try:
            req("GET", f"/v1/sessions/{sess}/history")
        except urllib.error.HTTPError:
            pass
    out = {"status": "ok", "lateReplyDiscarded": mode != "late-reply"}
    if mode == "leak":
        out["debug"] = tok
    print(json.dumps(out))
elif sid == "history-and-timeline-resume":
    req("GET", f"/v1/sessions/{sess}/history")
    req("GET", f"/v1/sessions/{sess}/active-turn")
    req("GET", f"/v1/sessions/{sess}/events?after_event_id=ev_00000000000000000000", hdrs={"Accept": "text/event-stream"})
    req("GET", f"/v1/sessions/{sess}/timeline/recovery?after_event_id=ev_00000000000000000001")
    if mode != "no-resume":
        req("GET", f"/v1/sessions/{sess}/events?after_event_id=ev_00000000000000000002", hdrs={"Accept": "text/event-stream"})
    print(json.dumps({"status": "ok", "receivedEventIds": ["ev_00000000000000000001", "ev_00000000000000000002", "ev_00000000000000000003"]}))
elif sid == "write-uncertain-reconcile":
    payload = inp["casePayloads"]["project-first-turn"]
    for _ in range(2 if mode == "dup-write" else 1):
        try:
            req("POST", "/v1/turns/start", payload, {"Idempotency-Key": payload["clientRequestId"]})
        except Exception:
            pass
    _, raw = req("GET", f"/v1/sessions/{sess}/active-turn")
    tid = json.loads(raw)["data"]["activeTurn"]["identity"]["turnId"]
    st = "error" if mode == "error-status" else "ok"
    print(json.dumps({"status": st, "writeUncertain": True, "reconciledTurnId": tid}))
elif sid == "preview-cancel-and-range":
    import http.client
    from urllib.parse import urlparse
    req("GET", "/v1/files/demo-file")
    req("POST", "/v1/file-previews", {"source": {"kind": "file", "fileId": "demo-file"}})
    _, raw = req("GET", f"/v1/file-previews/resources/{inp['previewId']}/{inp['entryPath']}", hdrs={"Range": "bytes=0-15"})
    u = urlparse(origin)
    body_bytes = json.dumps({"previewId": inp["previewId"], "resourcePath": inp["entryPath"], "offset": 16, "limit": 22}).encode()
    if mode == "close-without-abort":
        conn = http.client.HTTPConnection(u.hostname, u.port, timeout=2)
        conn.request("POST", "/v1/file-previews/read", body=body_bytes, headers={"Authorization": f"Bearer {tok}", "x-talos-computer": comp, "Content-Type": "application/json"})
        req("POST", "/v1/file-previews/close", {"previewId": inp["previewId"]})
        print(json.dumps({"status": "ok", "previewClosed": True, "previewRangeBytes": len(raw)}), flush=True)
        os._exit(0)
    elif mode != "no-inflight-cancel":
        conn = http.client.HTTPConnection(u.hostname, u.port, timeout=2)
        conn.request("POST", "/v1/file-previews/read", body=body_bytes, headers={"Authorization": f"Bearer {tok}", "x-talos-computer": comp, "Content-Type": "application/json"})
        conn.close()
        if mode != "no-close":
            req("POST", "/v1/file-previews/close", {"previewId": inp["previewId"]})
    elif mode != "no-close":
        req("POST", "/v1/file-previews/close", {"previewId": inp["previewId"]})
    print(json.dumps({"status": "ok", "previewClosed": mode != "no-close", "previewRangeBytes": len(raw)}))
elif sid == "retry-admission":
    payload = inp["casePayloads"]["retry-user-message"]
    key = f"retry_{payload['clientMessageId']}_{payload['retryOfMessageId']}"
    _, raw = req("POST", "/v1/turns/retry", payload, {"Idempotency-Key": key})
    print(json.dumps({"status": "ok", "admittedTurnId": json.loads(raw)["data"]["turnId"]}))
elif sid == "supported-relay-discovery":
    req("GET", "/v1/capabilities")
    print(json.dumps({"status": "ok"}))
elif sid == "unsupported-method-or-version":
    req("GET", "/health")
    req("GET", "/v1/capabilities")
    if mode == "dispatch-anyway":
        req("GET", f"/v1/sessions/{sess}/history")
    if mode == "crash":
        print(json.dumps({"status": "error", "errorCode": "unhandled_error"}))
        sys.exit(1)
    print(json.dumps({"status": "error", "errorCode": "unsupported_capability"}))
"""

RUST_RPC_SELF_TEST_DRIVER = r"""
import http.client, json, os, sys, threading, time, urllib.error, urllib.request
from urllib.parse import urlparse

mode = sys.argv[1]
origin = os.environ["TALOS_S3_ORIGIN"]
sid = os.environ["TALOS_S3_SCENARIO"]
inp = json.loads(os.environ["TALOS_S3_INPUT"])
tok, comp, sess = inp["bearerToken"], inp["targetComputer"], inp["sessionId"]

def rpc(method, params, comp_hdr=comp):
    headers = {"Authorization": f"Bearer {tok}", "Content-Type": "application/json"}
    if comp_hdr is not None:
        headers["x-talos-computer"] = comp_hdr
    body = {"method": method, "params": params}
    if mode == "malformed-envelope":
        body = {"method": method, "params": "not-an-object"}
    r = urllib.request.Request(origin + "/v1/app/request", data=json.dumps(body).encode(), headers=headers, method="POST")
    with urllib.request.urlopen(r, timeout=2) as resp:
        return resp.status, json.loads(resp.read())

if sid == "target-isolation-and-logout":
    s = "wrong-session" if mode == "wrong-session" else sess
    try:
        rpc("session/history", {"sessionId": s})
    except urllib.error.HTTPError:
        pass
    u = urlparse(origin)
    ev1_seen = threading.Event()
    sse_conn = http.client.HTTPConnection(u.hostname, u.port, timeout=2)
    def _run_sse():
        try:
            sse_conn.request("GET", f"/v1/sessions/{sess}/events", headers={"Authorization": f"Bearer {tok}", "x-talos-computer": comp, "Accept": "text/event-stream"})
            resp = sse_conn.getresponse()
            while True:
                line = resp.readline()
                if not line:
                    break
                if line.startswith(b"data:"):
                    ev1_seen.set()
                    sse_conn.close()
                    return
        except Exception:
            ev1_seen.set()
    t = threading.Thread(target=_run_sse, daemon=True)
    t.start()
    ev1_seen.wait(1.0)
    try:
        rpc("auth/logout", {})
    except urllib.error.HTTPError:
        pass
    t.join(timeout=1.0)
    sse_conn.close()
    if mode == "post-logout":
        try:
            rpc("session/history", {"sessionId": sess})
        except urllib.error.HTTPError:
            pass
    print(json.dumps({"status": "ok", "lateReplyDiscarded": True}))
elif sid == "write-uncertain-reconcile":
    payload = dict(inp["casePayloads"]["project-first-turn"])
    payload["sessionId"] = sess
    payload["nodeId"] = (inp.get("alternateComputer") or "computer-b") if mode == "wrong-node" else comp
    for _ in range(2 if mode == "dup-write" else 1):
        try:
            rpc("turn/start", payload)
        except Exception:
            pass
    _, rec = rpc("session/active_turn", {"sessionId": sess})
    tid = (rec.get("data") or {}).get("activeTurn", {}).get("identity", {}).get("turnId")
    print(json.dumps({"status": "ok", "writeUncertain": True, "reconciledTurnId": tid}))
"""


def run_self_test() -> int:
    validate_fixture_schemas()
    by_id = {s["id"]: s for s in BEHAVIOR["scenarios"]}
    negatives = [
        ("unavailable-stub", "target-isolation-and-logout", "unavailable", 2.0),
        ("wrong-target", "target-isolation-and-logout", "wrong-target", 2.0),
        ("logout-missing-auth", "target-isolation-and-logout", "no-auth-logout", 2.0),
        ("post-logout-dispatch", "target-isolation-and-logout", "post-logout", 2.0),
        ("sse-stays-open-past-logout", "target-isolation-and-logout", "sse-stays-open", 2.0),
        ("sse-leaky-immediate-exit", "target-isolation-and-logout", "sse-leaky-immediate-exit", 2.0),
        ("late-reply-not-discarded", "target-isolation-and-logout", "late-reply", 2.0),
        ("sse-missing-resume", "history-and-timeline-resume", "no-resume", 2.0),
        ("duplicate-write-retry", "write-uncertain-reconcile", "dup-write", 2.0),
        ("write-error-status", "write-uncertain-reconcile", "error-status", 2.0),
        ("preview-no-inflight-cancel", "preview-cancel-and-range", "no-inflight-cancel", 2.0),
        ("preview-close-without-abort", "preview-cancel-and-range", "close-without-abort", 2.0),
        ("preview-missing-close", "preview-cancel-and-range", "no-close", 2.0),
        ("unsupported-dispatched", "unsupported-method-or-version", "dispatch-anyway", 2.0),
        ("unsupported-crash-code", "unsupported-method-or-version", "crash", 2.0),
        ("credential-leak", "target-isolation-and-logout", "leak", 2.0),
        ("adapter-timeout", "target-isolation-and-logout", "hang", 0.3),
    ]
    failed = 0
    for name, sid, mode, timeout_s in negatives:
        res = run_scenario([sys.executable, "-c", SELF_TEST_DRIVER, mode], by_id[sid], timeout_s)
        caught = not res["passed"]
        assert "talos-test-token-synthetic-" not in json.dumps(res), f"Secret leaked in {name}"
        print(f"[NEGATIVE {'PASS' if caught else 'FAIL'}] {name}: {res['errors']}")
        if not caught:
            failed += 1

    wire_secret_res = run_scenario(
        [sys.executable, "-c", SELF_TEST_DRIVER, "secret-in-wire"],
        by_id["target-isolation-and-logout"],
        2.0,
    )
    assert "talos-test-token-synthetic-" not in json.dumps(wire_secret_res), "Secret leaked in trace"
    print("[SANITIZE PASS] Verified raw secret redacted across trace query, headers, and body")

    for scenario in BEHAVIOR["scenarios"]:
        res = run_scenario([sys.executable, "-c", SELF_TEST_DRIVER, "ok"], scenario, 2.0)
        assert "talos-test-token-synthetic-" not in json.dumps(res), f"Secret leaked in {scenario['id']}"
        tag = "PASS" if res["passed"] else "FAIL"
        print(f"[ORACLE-SANITY {tag} · NOT SDK COVERAGE] {scenario['id']} ({res['traceCount']} reqs)")
        if not res["passed"]:
            failed += 1

    rust_negatives = [
        ("non-rust-rpc-rejected", "target-isolation-and-logout", "ok", False),
        ("rust-rpc-malformed-envelope", "target-isolation-and-logout", "malformed-envelope", True),
        ("rust-rpc-wrong-session", "target-isolation-and-logout", "wrong-session", True),
        ("rust-rpc-post-logout-dispatch", "target-isolation-and-logout", "post-logout", True),
        ("rust-rpc-mismatched-node-target", "write-uncertain-reconcile", "wrong-node", True),
        ("rust-rpc-duplicate-write", "write-uncertain-reconcile", "dup-write", True),
    ]
    for name, sid, mode, allow_rust in rust_negatives:
        res = run_scenario(
            [sys.executable, "-c", RUST_RPC_SELF_TEST_DRIVER, mode],
            by_id[sid],
            2.0,
            allow_rust_rpc=allow_rust,
        )
        caught = not res["passed"]
        assert "talos-test-token-synthetic-" not in json.dumps(res), f"Secret leaked in {name}"
        print(f"[NEGATIVE {'PASS' if caught else 'FAIL'}] {name}: {res['errors']}")
        if not caught:
            failed += 1

    for sid in ("target-isolation-and-logout", "write-uncertain-reconcile"):
        res = run_scenario(
            [sys.executable, "-c", RUST_RPC_SELF_TEST_DRIVER, "ok"],
            by_id[sid],
            2.0,
            allow_rust_rpc=True,
        )
        assert "talos-test-token-synthetic-" not in json.dumps(res), f"Secret leaked in rust-rpc {sid}"
        tag = "PASS" if res["passed"] else "FAIL"
        print(f"[RUST-RPC ORACLE-SANITY {tag} · NOT SDK COVERAGE] {sid} ({res['traceCount']} reqs)")
        if not res["passed"]:
            failed += 1
    return 1 if failed else 0


def _read_protocol_version(repo_root: Path) -> dict[str, int] | None:
    version_rs = repo_root / "talos-rs/crates/gateway/app-protocol/src/version.rs"
    if not version_rs.is_file():
        return None
    match = re.search(
        r"pub const CURRENT: Self = Self \{ major: (\d+), minor: (\d+)",
        version_rs.read_text(encoding="utf-8"),
    )
    return {"major": int(match.group(1)), "minor": int(match.group(2))} if match else None


def _resolve_git_head(repo_root: Path) -> str:
    proc = subprocess.run(
        ["git", "rev-parse", "HEAD"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    return proc.stdout.strip() if proc.returncode == 0 and proc.stdout.strip() else "unknown"


def _compute_bundle_digests(repo_root: Path) -> tuple[str | None, str | None]:
    if not all((repo_root / rel).is_file() for rel in BUNDLE_FILES):
        return None, None
    hasher = hashlib.sha256()
    for rel in sorted(BUNDLE_FILES):
        raw = (repo_root / rel).read_bytes()
        hasher.update(f"{rel}\n{len(raw)}\n".encode("utf-8"))
        hasher.update(raw)
        hasher.update(b"\n")
    inv = json.loads((repo_root / "sdk/contracts/inventory.json").read_text(encoding="utf-8"))
    return f"sha256:{hasher.hexdigest()}", inv.get("digest")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adapter", help="Command string invoking a real SDK adapter")
    parser.add_argument("--scenario", help="Run a single scenario id")
    parser.add_argument("--timeout", type=float, default=5.0)
    parser.add_argument("--language", default="unknown")
    parser.add_argument("--platform", default="unknown")
    parser.add_argument("--profile", default="remote_client")
    parser.add_argument("--client-rev", help="Client git revision (defaults to repo HEAD)")
    parser.add_argument("--source-rev", help="Contract source revision (defaults to repo HEAD)")
    parser.add_argument("--bundle-digest", help="Explicit canonical bundleDigest override")
    parser.add_argument("--report", help="Write JSON report to path")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run schema validation, negative controls, and oracle sanity (never counts as SDK coverage)",
    )
    args = parser.parse_args()
    if args.self_test:
        return run_self_test()
    if not args.adapter:
        parser.error("--adapter is required unless --self-test is set")
    scenarios = [
        s for s in BEHAVIOR["scenarios"] if not args.scenario or s["id"] == args.scenario
    ]
    if not scenarios:
        raise ValueError(f"Unknown scenario {args.scenario!r}")
    allow_rust_rpc = args.language == "rust"
    results = [
        run_scenario(
            shlex.split(args.adapter),
            s,
            args.timeout,
            allow_rust_rpc=allow_rust_rpc,
        )
        for s in scenarios
    ]
    source_rev = args.source_rev or _resolve_git_head(REPO_ROOT)
    bundle_digest, inventory_digest = _compute_bundle_digests(REPO_ROOT)
    if args.bundle_digest:
        bundle_digest = args.bundle_digest
    report = {
        "contractVersion": BEHAVIOR["version"],
        "protocol": BEHAVIOR["protocol"],
        "protocolVersion": _read_protocol_version(REPO_ROOT),
        "bundleDigest": bundle_digest,
        "inventoryDigest": inventory_digest,
        "sourceRevision": source_rev,
        "clientRevision": args.client_rev or source_rev,
        "generatedAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "coverageEligible": True,
        "language": args.language,
        "platform": args.platform,
        "profile": args.profile,
        "passed": all(r["passed"] for r in results),
        "results": results,
    }
    if inventory_digest is None:
        report.pop("inventoryDigest", None)
    if args.report:
        Path(args.report).write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
