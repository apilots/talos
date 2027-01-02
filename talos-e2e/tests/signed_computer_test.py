"""Exercise Native E2E signing against a local verifier and real OpenSSL keys."""
import base64
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from e2e_net import http_json_response, multipart_body, register_connections_origin, signed_computer_headers
from signed_computer import _binding


def decode(value):
    return base64.urlsafe_b64decode(value + "=" * (-len(value) % 4))


class SigningTests(unittest.TestCase):
    def setUp(self):
        self.requests = []
        requests = self.requests

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                requests.append((self.path, self.headers, body))
                payload = json.dumps({"status": "success", "data": {}}).encode()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, *_args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.origin = f"http://127.0.0.1:{self.server.server_port}"
        register_connections_origin(self.origin)

    def test_enrollment_and_exact_wire_binding(self):
        status, _ = http_json_response(self.origin + "/v1/files?cursor=a%2Fb", {"x": 1},
                                       token="test-token", computer_id="computer")
        self.assertEqual(status, 200)
        self.assertEqual([r[0] for r in self.requests],
                         ["/v1/computers/computer/resolve", "/v1/files?cursor=a%2Fb"])
        _, headers, body = self.requests[-1]
        version, public, issued, nonce, signature = headers["x-talos-device-proof"].split(".")
        self.assertEqual(version, "v2")
        key = "ed25519-pub:" + public
        self.assertEqual(headers["x-talos-device-key"], key)
        binding = _binding("POST", self.requests[-1][0], body, "application/json", "")
        transcript = f"talos-native-v2\ncomputer\n{key}\n{issued}\n{nonce}\n{binding}".encode()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "public.der").write_bytes(bytes.fromhex("302a300506032b6570032100") + decode(public))
            (root / "message").write_bytes(transcript)
            (root / "signature").write_bytes(decode(signature))
            subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
                            "-inkey", str(root / "public.der"), "-in", str(root / "message"),
                            "-sigfile", str(root / "signature")], check=True, capture_output=True)
        signed_computer_headers(self.origin + "/v1/files", "test-token", "computer")
        self.assertEqual(len(self.requests), 2)

    def test_local_gateway_remains_unsigned(self):
        # An unregistered origin represents the local Server gateway.
        other = ThreadingHTTPServer(("127.0.0.1", 0), self.server.RequestHandlerClass)
        thread = threading.Thread(target=other.serve_forever, daemon=True)
        thread.start()
        try:
            http_json_response(f"http://127.0.0.1:{other.server_port}/v1/projects", {},
                               token="test-token", computer_id="local")
            self.assertEqual(len(self.requests), 1)
            self.assertIsNone(self.requests[0][1].get("x-talos-device-proof"))
        finally:
            other.shutdown()
            other.server_close()

    def test_multipart_preserves_binary_bytes(self):
        body, content_type = multipart_body([("file", "test.bin", "application/octet-stream", b"\x00\xff")])
        boundary = content_type.split("boundary=", 1)[1].encode()
        self.assertIn(b"\x00\xff", body)
        self.assertTrue(body.endswith(b"--" + boundary + b"--\r\n"))


if __name__ == "__main__":
    unittest.main()
