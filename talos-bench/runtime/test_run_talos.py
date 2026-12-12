import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from run_talos import capture_answer, capture_provider_http_failures


class ReflectionConfigTests(unittest.TestCase):
    def test_arena_mode_rejects_unsupported_reflection_override(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        import run_talos

        with TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "release/current/bin/talos"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"\x7fELF\x02\x01" + bytes(12) + (183).to_bytes(2, "little"))
            options = SimpleNamespace(logs=root / "logs")
            for value in ("0", "1", "invalid"):
                with self.subTest(value=value), \
                     patch.object(run_talos, "PRODUCT", root), \
                     patch.object(run_talos.platform, "machine", return_value="aarch64"), \
                     patch.dict("os.environ", {"TALOS_BENCH_MEMORY_REFLECTION": value}, clear=True):
                    with self.assertRaises(ValueError):
                        run_talos.run(options, None, None)

    def test_model_runner_forwards_reflection_setting(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        import run_talos

        llm = {"provider": "test", "model": "test-model", "test": {
            "models": [{"id": "test-model"}],
        }}
        with TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "bin/talos"
            binary.parent.mkdir()
            binary.write_bytes(b"\x7fELF\x02\x01" + bytes(12) + (183).to_bytes(2, "little"))
            options = SimpleNamespace(logs=root / "logs", run_id=None, capture=None,
                                      include_content=False, instruction="test")

            for value, expected in ((None, True), ("1", True), ("0", False)):
                with self.subTest(value=value):
                    options.logs = root / ("default" if value is None else value)

                    def run_command(command, *, env, **kwargs):
                        config = json.loads(Path(env["TALOS_CONFIG"]).read_text())
                        self.assertEqual(config["worker"]["memory"]["reflection_enabled"], expected)
                        return SimpleNamespace(returncode=0)

                    environment = {} if value is None else {"TALOS_BENCH_MEMORY_REFLECTION": value}
                    with patch.object(run_talos, "PRODUCT", root), \
                         patch.object(run_talos.platform, "machine", return_value="aarch64"), \
                         patch.object(run_talos.subprocess, "check_output", return_value="talos test"), \
                         patch.object(run_talos.subprocess, "run", side_effect=run_command), \
                         patch.dict("os.environ", environment, clear=True):
                        self.assertEqual(run_talos.run(options, llm, None), 0)
                    metadata = json.loads((options.logs / "talos-run.json").read_text())
                    self.assertEqual(metadata["memory_reflection"], expected)


class CaptureAnswerTests(unittest.TestCase):
    def test_only_the_matching_terminal_footer_is_removed(self):
        identity = {"sessionId": "session-1", "turnId": "turn-1"}
        footer = json.dumps({**identity, "status": "completed"}).encode() + b"\n"
        other = json.dumps({**identity, "turnId": "answer", "status": "completed"}).encode() + b"\n"
        with TemporaryDirectory() as directory:
            logs = Path(directory)
            (logs / "talos-trajectory.json").write_text(json.dumps({"identity": identity}))
            raw = logs / "talos.stdout.txt"
            answer = logs / "answer.txt"
            for stdout, expected in (
                (b"first line\nsecond line\n" + footer, b"first line\nsecond line\n"),
                (other + footer, other),
                (footer + footer, footer),
                (other, other),
                (b"legacy answer\n", b"legacy answer\n"),
                (footer, b""),
            ):
                with self.subTest(stdout=stdout):
                    raw.write_bytes(stdout)
                    capture_answer(answer, logs)
                    self.assertEqual(answer.read_bytes(), expected)
                    self.assertEqual(raw.read_bytes(), stdout)


class ProviderRetryEvidenceTests(unittest.TestCase):
    def test_durable_stream_failure_survives_removal_of_the_runtime_home(self):
        with TemporaryDirectory() as temporary:
            logs = Path(temporary)
            private = logs / "provider-logs"
            private.mkdir()
            fields = {"event": "stream_failure", "phase": "stream", "protocol": "chat", "attempt": 1,
                      "max_attempts": 1, "elapsed_ms": 90300, "failure": "timeout",
                      "provider": "arena", "model": "test-model", "stream": True,
                      "will_retry": False, "http_status": 200,
                      "upstream_request_id": "1" * 64, "response_headers_ms": 20,
                      "first_byte_ms": 30, "last_byte_ms": 300, "idle_ms": 90000,
                      "received_bytes": 42, "stream_idle_secs": 90,
                      "stream_total_secs": 900, "connect_secs": 10,
                      "is_connect": False, "message": "untrusted diagnostic"}
            event = {"target": "talos_llm_provider::http",
                     "timestamp": "2026-11-29T00:00:00Z", "fields": fields}
            context = {"target": "talos::diagnostic",
                       "fields": {"context": "upstream_request_id=stream-private-2: failure"}}
            native_log = private / "talos.log"
            native_log.write_text(json.dumps(event) + "\n" + json.dumps(context) + "\n"
                                  + '{"fields":{"upstream_request_id":"torn-private')
            from payload import populate_usage
            from types import SimpleNamespace

            populate_usage(logs, SimpleNamespace())
            for request_id in ("stream-private-2", "torn-private", "1" * 64):
                self.assertNotIn(request_id, native_log.read_text())
            record = json.loads((logs / "provider-http-failures.json").read_text())
            self.assertEqual(record, [{"timestamp": event["timestamp"], **{
                k: v for k, v in fields.items() if k not in ("event", "message", "upstream_request_id")}}])

    def test_shared_http_attempts_keep_retry_and_body_failure_distinct(self):
        with TemporaryDirectory() as directory:
            logs = Path(directory)
            private = logs / "provider-logs"
            private.mkdir()
            common = {"provider": "openai", "model": "wire-model", "protocol": "responses",
                      "max_attempts": 6}
            records = [
                {**common, "event": "http_rejection", "attempt": 1, "elapsed_ms": 10,
                 "http_status": 503, "upstream_request_id": "2" * 64, "will_retry": True},
                {**common, "event": "response_body_failure", "phase": "body", "attempt": 2, "elapsed_ms": 1000,
                 "http_status": 200, "upstream_request_id": "3" * 64, "failure": "timeout",
                 "response_headers_ms": 15, "response_secs": 1, "stream": False,
                 "will_retry": False},
            ]
            records.append({**records[1], "phase": "stream", "upstream_request_id": "4" * 64})
            (private / "talos.log").write_text("".join(
                json.dumps({"target": "talos_llm_provider::http",
                            "timestamp": f"2026-12-04T00:00:0{index}Z", "fields": fields}) + "\n"
                for index, fields in enumerate(records)
            ))
            self.assertEqual(capture_provider_http_failures(None, logs), 1)
            observed = json.loads((logs / "provider-http-failures.json").read_text())
            expected = [
                {"timestamp": f"2026-12-04T00:00:0{index}Z",
                 **{key: value for key, value in fields.items() if key not in ("event", "upstream_request_id")}}
                for index, fields in enumerate(records)
            ]
            expected[2]["phase"] = "body"
            self.assertEqual(observed, expected)

    def test_retains_retries_and_terminal_failures_without_remote_text(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            private = root / "home/logs"
            private.mkdir(parents=True)
            logs = root / "agent"
            logs.mkdir()
            fields = {"event": "http_rejection", "protocol": "responses", "attempt": 5,
                      "max_attempts": 6, "elapsed_ms": 80, "http_status": 502,
                      "will_retry": True, "upstream_request_id": "5" * 64, "message": "private diagnostic"}
            retry = {"timestamp": "2026-11-18T00:00:00Z", "target": "talos_llm_openai", "fields": fields}
            terminal = {**retry, "timestamp": "2026-11-18T00:00:00.100000001Z",
                        "fields": {**fields, "attempt": 6, "http_status": 504, "will_retry": False,
                                   "upstream_request_id": "https://example.invalid/private"}}
            timeout = {**retry, "timestamp": "2026-11-18T00:00:06.1Z",
                       "fields": {"event": "transport_failure", "protocol": "chat", "attempt": 1,
                                  "max_attempts": 6, "elapsed_ms": 120000, "failure": "timeout"}}
            (private / "talos.log.1").write_text(json.dumps(retry) + "\n")
            (private / "talos.log").write_text(json.dumps(terminal) + "\n" + json.dumps(timeout) + "\n{partial")
            self.assertEqual(capture_provider_http_failures(root / "home", logs), 1)
            preserved = (logs / "provider-http-failures.json").read_text()
            failures = json.loads(preserved)
            self.assertEqual(failures, [
                {"timestamp": retry["timestamp"], "protocol": "responses", "attempt": 5,
                 "max_attempts": 6, "elapsed_ms": 80, "http_status": 502,
                 "will_retry": True},
                {"timestamp": terminal["timestamp"], "protocol": "responses", "attempt": 6,
                 "max_attempts": 6, "elapsed_ms": 80, "http_status": 504, "will_retry": False},
                {"timestamp": timeout["timestamp"], "protocol": "chat", "attempt": 1,
                 "max_attempts": 6, "elapsed_ms": 120000, "failure": "timeout", "will_retry": False, "phase": "send"},
            ])
            self.assertNotIn("private", preserved)

    def test_new_retryable_statuses_are_captured(self):
        with TemporaryDirectory() as directory:
            logs = Path(directory)
            private = logs / "provider-logs"
            private.mkdir()
            fields = {"event": "http_rejection", "protocol": "chat", "attempt": 1,
                      "max_attempts": 6, "elapsed_ms": 10, "will_retry": True}
            statuses = [429, 500, 529]
            (private / "talos.log").write_text("".join(
                json.dumps({"target": "talos_llm_provider::http",
                            "timestamp": "2026-12-04T00:00:00Z",
                            "fields": {**fields, "http_status": status,
                                       "upstream_request_id": "legacy-raw-id"}}) + "\n"
                for status in statuses
            ))
            self.assertEqual(capture_provider_http_failures(None, logs), len(statuses))
            records = json.loads((logs / "provider-http-failures.json").read_text())
            self.assertEqual([record["http_status"] for record in records], statuses)
            self.assertTrue(all("upstream_request_id" not in record for record in records))

    def test_custom_provider_evidence_omits_raw_request_identity(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "home/logs").mkdir(parents=True)
            logs = root / "agent"
            logs.mkdir()
            fields = {"event": "http_rejection", "protocol": "chat", "attempt": 1,
                      "max_attempts": 1, "elapsed_ms": 42, "http_status": 502,
                      "will_retry": False, "provider": "arena", "model": "test-model",
                      "stream": True, "upstream_request_id": "6" * 64}
            event = {"target": "talos_llm_provider::protocol_provider",
                     "timestamp": "2026-11-29T00:00:00Z", "fields": fields}
            (root / "home/logs/talos.log").write_text(json.dumps(event) + "\n")
            self.assertEqual(capture_provider_http_failures(root / "home", logs), 0)
            captured = json.loads((logs / "provider-http-failures.json").read_text())
            self.assertEqual(captured, [{"timestamp": event["timestamp"], **{
                k: v for k, v in fields.items() if k not in ("event", "upstream_request_id")}}])

    def test_unrelated_or_invalid_records_do_not_become_retry_evidence(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "home/logs").mkdir(parents=True)
            logs = root / "agent"
            logs.mkdir()
            fields = {"event": "http_rejection", "protocol": "responses", "attempt": 1,
                      "max_attempts": 6, "elapsed_ms": 42, "http_status": 502, "will_retry": True}
            original = {"target": "talos_llm_openai", "timestamp": "2026-11-18T00:00:00Z", "fields": fields}
            records = [
                {**original, "target": "other"},
                {**original, "fields": {**fields, "attempt": "1"}},
                {**original, "fields": {**fields, "http_status": 401}},
                {**original, "fields": {**fields, "attempt": 6}},
                {**original, "fields": {**fields, "event": "other"}},
            ]
            (root / "home/logs/talos.log").write_text("\n".join(map(json.dumps, records)))
            self.assertEqual(capture_provider_http_failures(root / "home", logs), 0)
            self.assertEqual(json.loads((logs / "provider-http-failures.json").read_text()), [])
