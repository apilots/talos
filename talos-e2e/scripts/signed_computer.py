"""Signed Native Computer requests for real E2E ingress.

The test device is enrolled through the same resolve endpoint as the SDK.
Private keys live in a process-owned temporary directory and never enter logs.
"""
from __future__ import annotations

import base64
import hashlib
import json
import os
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _binding(method: str, path: str, body: bytes, content_type: str, range_header: str) -> str:
    digest = hashlib.sha256()
    for field in (method.encode(), path.encode(), body, content_type.strip().encode(), range_header.strip().encode()):
        digest.update(len(field).to_bytes(8, "big"))
        digest.update(field)
    return "v2:" + _b64(digest.digest())


class ResolveFailed(Exception):
    """Preserve the server's authorization failure for negative E2E assertions."""

    def __init__(self, status: int, payload: object):
        super().__init__("Computer route resolution failed")
        self.status = status
        self.payload = payload


class _Device:
    def __init__(self, directory: str):
        self.key_path = str(Path(directory) / "device.pem")
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", self.key_path],
                       check=True, capture_output=True)
        public_der = subprocess.check_output(["openssl", "pkey", "-in", self.key_path, "-pubout", "-outform", "DER"])
        public = public_der[-32:]
        if len(public_der) != 44 or not public_der.startswith(bytes.fromhex("302a300506032b6570032100")):
            raise RuntimeError("Unexpected Ed25519 public key encoding")
        self.public = _b64(public)
        self.key_id = "ed25519-pub:" + self.public

    def sign(self, computer_id: str, binding: str) -> str:
        issued = int(time.time())
        nonce = str(uuid.uuid4())
        message = f"talos-native-v2\n{computer_id}\n{self.key_id}\n{issued}\n{nonce}\n{binding}"
        # OpenSSL's Ed25519 one-shot signing requires a seekable input.
        with tempfile.NamedTemporaryFile(dir=Path(self.key_path).parent) as transcript:
            transcript.write(message.encode())
            transcript.flush()
            signature = subprocess.check_output(
                ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", self.key_path, "-in", transcript.name])
        return f"v2.{self.public}.{issued}.{nonce}.{_b64(signature)}"


_lock = threading.Lock()
_connections_origins: dict[str, str] = {}


def register_connections_origin(url: str, *, control_origin: str | None = None) -> None:
    """Mark a fixture's Connections origin, including each explicitly served alias."""
    parsed = urllib.parse.urlsplit(url)
    origin = urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, "", "", ""))
    _connections_origins[origin] = control_origin or origin


def is_connections_origin(url: str) -> bool:
    parsed = urllib.parse.urlsplit(url)
    return urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, "", "", "")) in _connections_origins

_devices: dict[str, tuple[tempfile.TemporaryDirectory, _Device]] = {}
_enrolled: set[tuple[str, str, str]] = set()


def forget_connections_enrollments(control_origin: str) -> None:
    """Resolve devices again after the fixture restarts its Control process."""
    with _lock:
        _enrolled.difference_update(entry for entry in tuple(_enrolled) if entry[0] == control_origin)


def _device(token: str) -> _Device:
    # Caller holds _lock. Separate device identities for separate account proofs.
    if token not in _devices:
        directory = tempfile.TemporaryDirectory(prefix="talos-e2e-device-", dir=os.environ.get("TALOS_E2E_TMP_ROOT"))
        _devices[token] = (directory, _Device(directory.name))
    return _devices[token][1]


def signed_computer_headers(url: str, token: str, computer_id: str, *, method: str = "GET",
                            body: bytes = b"", content_type: str = "", range_header: str = "",
                            cafile: str | None = None, enrollment_computer_id: str | None = None) -> dict[str, str]:
    """Enroll a test device and sign the exact final HTTP request bytes."""
    parsed = urllib.parse.urlsplit(url)
    if not parsed.scheme or not parsed.netloc or not computer_id or not token:
        raise ValueError("Signed Computer requests require an origin, token and Computer ID")
    origin = urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, "", "", ""))
    path = urllib.parse.urlunsplit(("", "", parsed.path or "/", parsed.query, ""))
    with _lock:
        device = _device(token)
        enrollment_id = enrollment_computer_id or computer_id
        control_origin = _connections_origins.get(origin, origin)
        enrollment = (control_origin, token, enrollment_id)
        if enrollment not in _enrolled:
            proof_binding = "talos.device-access.v1." + _b64(hashlib.sha256(token.encode()).digest())
            proof = device.sign(enrollment_id, proof_binding)
            payload = json.dumps({"targetSessionId": "@computer", "operations": ["computerRequest"],
                                  "deviceKeyId": device.key_id}).encode()
            resolve_url = control_origin + "/v1/computers/" + urllib.parse.quote(enrollment_id, safe="") + "/resolve"
            request = urllib.request.Request(resolve_url, data=payload, method="POST", headers={
                "Authorization": "Bearer " + token, "Content-Type": "application/json",
                "x-talos-device-key": device.key_id, "x-talos-device-proof": proof,
            })
            handlers = [urllib.request.ProxyHandler({})]
            if cafile:
                handlers.append(urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=cafile)))
            opener = urllib.request.build_opener(*handlers)
            try:
                with opener.open(request, timeout=30) as response:
                    result = json.load(response)
                    if result.get("status") != "success":
                        raise ResolveFailed(response.status, result)
            except urllib.error.HTTPError as error:
                try:
                    result = json.load(error)
                except ValueError:
                    result = {"status": "error", "error": {"message": "Computer route resolution failed"}}
                raise ResolveFailed(error.code, result) from error
            _enrolled.add(enrollment)
    binding = _binding(method.upper(), path, body, content_type, range_header)
    return {
        "Authorization": "Bearer " + token, "x-talos-computer": computer_id,
        "x-talos-device-key": device.key_id, "x-talos-route-fallback": "native",
        "x-talos-device-proof": device.sign(computer_id, binding),
    }
