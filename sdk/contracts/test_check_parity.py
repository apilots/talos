"""Positive contract checks for feat-076 S4 parity gate (sdk/contracts/check_parity.py)."""

from __future__ import annotations

import json
import subprocess
import sys
import unittest
from datetime import datetime, timezone
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import check_parity  # noqa: E402
import stateful  # noqa: E402


def _make_report(
    bundle: dict,
    *,
    language: str = "rust",
    platform: str = "linux",
    profile: str = "remote_client",
    scenarios: list[str] | None = None,
    generated_at: str | None = None,
    **overrides: object,
) -> dict:
    sc_ids = scenarios if scenarios is not None else list(bundle["mandatoryScenarios"][profile])
    history = ("GET", "/v1/sessions/demo/history")
    events = ("GET", "/v1/sessions/demo/events")
    from conformance import BEHAVIOR, DIRECTORY, directory_route
    requests = {
        "account-directory": [directory_route(name) for name in DIRECTORY],
        "target-isolation-and-logout": [history, events, ("POST", "/v1/auth/logout")],
        "project-turn-admission": [("POST", "/v1/turns/start")],
        "preview-cancel-and-range": [("POST", "/v1/file-previews"), ("POST", "/v1/file-previews/read"), ("GET", "/v1/file-previews/resources/demo/report.txt"), ("POST", "/v1/file-previews/close")],
        "retry-admission": [("POST", "/v1/turns/retry")],
        "supported-relay-discovery": [("GET", "/health"), ("GET", "/v1/capabilities")],
    }
    from positive import SCENARIO, examples, probes
    from probe_server import route
    traces = {}
    for scenario in BEHAVIOR["scenarios"]:
        if "loginIdentity" in scenario:
            requests[scenario["id"]] = requests["account-directory"]
        if scenario["id"] in bundle["_recovery"]:
            trace = []
            for op, status, cursor in stateful.expected_reads(scenario["id"]):
                method, path = route(bundle["_remote"][op]["http"], {"sessionId": scenario["sessionId"]})
                query = {"after_event_id": cursor} if cursor else {}
                trace.append(dict(method=method, path=path, status=status, query=query,
                                  headers={"accept": "text/event-stream"}))
            traces[scenario["id"]] = trace
        if "steps" in scenario:
            trace = []
            for wave in scenario["steps"]:
                for op, params, _ in wave:
                    method, path = route(bundle["_flowRoutes"][op]["http"], params)
                    trace.append(dict(method=method, path=path, status=200, body={"method": op, "params": params}))
            traces[scenario["id"]] = trace
        if "examples" in scenario:
            requests[scenario["id"]] = [
                route(bundle["_remote"][op]["http"], case["params"] or {})
                for op, case in examples(scenario).items()
            ]
    generated = []
    for op, case in probes().items():
        method, path = route(bundle["_remote"][op]["http"], case["params"] or {})
        if op == "auth/mcpOauthCallback":
            generated.append({"verifiedURL": path})
        else:
            event = {"method": method, "path": path, "status": 101 if op == "stream/desktop" else 200}
            if path == "/v1/app/request":
                event["body"] = {"method": op, "params": case["params"]}
            generated.append(event)
    traces[SCENARIO] = generated
    for sid, calls in requests.items():
        traces[sid] = [dict(method=m, path=p, status=206 if "/resources/" in p else 200) for m, p in calls]
    report = {
        "contractVersion": bundle["contractVersion"],
        "protocol": bundle["protocol"],
        "protocolVersion": dict(bundle["protocolVersion"]),
        "coverageEligible": True,
        "bundleDigest": bundle["bundleDigest"],
        "inventoryDigest": bundle["inventoryDigest"],
        "language": language,
        "platform": platform,
        "profile": profile,
        "clientRevision": bundle["sourceRevision"],
        "sourceRevision": bundle["sourceRevision"],
        "generatedAt": generated_at or datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"),
        "passed": True,
        "results": [
            {"scenario": sid, "passed": True, "errors": [], "traceCount": len(traces.get(sid, [])),
             "trace": traces.get(sid, [])}
            for sid in sc_ids
        ],
    }
    report.update(overrides)
    return report


def _write_json(directory: Path, name: str, payload: object) -> Path:
    path = directory / name
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return path


class TestBundleAndRegen(unittest.TestCase):
    def test_bundle_digest_is_deterministic(self) -> None:
        first = check_parity.compute_bundle_info(REPO_ROOT, source_rev="rev-abc")
        second = check_parity.compute_bundle_info(REPO_ROOT, source_rev="rev-abc")
        self.assertEqual(first["bundleDigest"], second["bundleDigest"])
        self.assertTrue(first["bundleDigest"].startswith("sha256:"))
        self.assertEqual(first["inventorySummary"]["classificationPercent"], 100.0)
        self.assertIn("supported-relay-discovery", first["mandatoryScenarios"]["remote_client"])
        self.assertIn("project-turn-admission", first["mandatoryScenarios"]["remote_client"])

    def test_check_regen_clean(self) -> None:
        with TemporaryDirectory() as tmp:
            repo = Path(tmp)
            subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
            subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=repo, check=True)
            subprocess.run(["git", "config", "user.name", "Test"], cwd=repo, check=True)
            tracked = repo / "generated.txt"
            tracked.write_text("v1\n", encoding="utf-8")
            subprocess.run(["git", "add", "generated.txt"], cwd=repo, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=repo, check=True)

            ok = check_parity.check_clean_regeneration(
                repo,
                command=[sys.executable, "-c", "open('generated.txt', 'w').write('v1\\n')"],
                runs=2,
                verify_touched=["generated.txt"],
            )
            self.assertTrue(ok["passed"], ok)


class TestAggregateEvidence(unittest.TestCase):
    def setUp(self) -> None:
        self.rev = "deadbeef1234567890"
        self.bundle = check_parity.compute_bundle_info(REPO_ROOT, source_rev=self.rev)
        self.now = datetime(2026, 12, 30, 12, 0, 0, tzinfo=timezone.utc)
        self.now_iso = "2026-12-30T12:00:00Z"

    def _run_agg(
        self,
        tmp: Path,
        reports: list[tuple[str, dict]],
        required: list[str],
        *,
        exclusions: list[dict] | None = None,
        max_age_seconds: int | None = None,
    ) -> dict:
        paths = [_write_json(tmp, name, payload) for name, payload in reports]
        excl_path = _write_json(tmp, "exclusions.json", exclusions) if exclusions is not None else None
        return check_parity.aggregate_reports(
            REPO_ROOT,
            report_paths=paths,
            required_targets=required,
            expected_rev=self.rev,
            exclusions_path=excl_path,
            max_age_seconds=max_age_seconds,
            now=self.now,
        )

    def test_explicit_retirement_preserves_remaining_scenario_evidence(self) -> None:
        prior = {"scenarios": [{"id": "read", "positiveOperations": ["legacy/read", "item/read"]}]}
        current = {"item/read": {}}
        bundle = {
            "_remote": current,
            "_positive": {"read": ["item/read"]},
            "_retired": check_parity._retired_operations({"retiredOperations": {"legacy/read": "Replaced by item/read"}}),
            "statefulScenarios": [],
        }
        errors = []
        check_parity._compare_requirements(current | {"legacy/read": {}}, prior, bundle, errors)
        self.assertEqual(errors, [])

    def test_current_contract_and_successful_special_transports(self) -> None:
        errors = []
        check_parity._compare_base(REPO_ROOT, "HEAD", self.bundle, errors)
        self.assertEqual(errors, [])
        trace = [
            {"method": "POST", "path": "/v1/app/request", "status": 200,
             "body": {"method": "swarm/list", "params": {"sessionId": "demo"}}},
            {"method": "GET", "path": "/v1/desktop/stream", "status": 101},
            {"method": "GET", "path": "/v1/file-previews/resources/demo/path/report.txt", "status": 206},
        ]
        for operation in ("transfer/appRequest", "stream/desktop", "transfer/filePreviewResource"):
            spec = self.bundle["_remote"][operation]
            self.assertTrue(check_parity._observed_transport(operation, spec, trace, "swift"), operation)

    def test_valid_full_matrix_and_compatible_older_minor_and_valid_exclusion(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            older_pv = {
                "major": self.bundle["protocolVersion"]["major"],
                "minor": max(0, self.bundle["protocolVersion"]["minor"] - 1),
            }
            reports = [
                ("rust.json", _make_report(self.bundle, language="rust", platform="linux", generated_at=self.now_iso)),
                ("ts.json", _make_report(self.bundle, language="typescript", platform="web", generated_at=self.now_iso, protocolVersion=older_pv)),
                ("swift.json", _make_report(self.bundle, language="swift", platform="macos", generated_at=self.now_iso)),
                ("kotlin.json", _make_report(self.bundle, language="kotlin", platform="jvm", generated_at=self.now_iso)),
            ]
            exclusions = [
                {
                    "target": "swift:macos:remote_client",
                    "operation": "artifact/list",
                    "owner": "mobile-sdk",
                    "reason": "Optional sessionArtifacts extension negotiated per server",
                    "unsupportedTest": "SDKTests.Parity.ArtifactUnsupportedTests",
                }
            ]
            res = self._run_agg(
                tmp,
                reports,
                [
                    "rust:linux:remote_client",
                    "typescript:web:remote_client",
                    "swift:macos:remote_client",
                    "kotlin:jvm:remote_client",
                ],
                exclusions=exclusions,
                max_age_seconds=3600,
            )
            self.assertTrue(res["passed"], res["errors"])
            for target in res["targets"].values():
                self.assertEqual(target["statefulScenarios"], sorted(self.bundle["statefulScenarios"]))
                self.assertEqual(target["positiveOperations"]["discovery/capabilities"],
                                 {"supported-relay-discovery": "GET /v1/capabilities"})
                self.assertEqual(target["positiveOperations"]["transfer/appRequest"],
                                 {"swarm-confirm-plan": "http_rpc_dispatch"})
            self.assertTrue(res["targets"]["typescript:web:remote_client"]["compatibleOlderClient"])
            self.assertEqual(len(res["exclusions"]), 1)

    def test_complete_developer_and_release_matrices(self) -> None:
        for mode in ("developer", "release"):
            required = list(check_parity.GATE_MODE_TARGETS[mode])
            with self.subTest(mode=mode), TemporaryDirectory() as directory:
                reports = []
                for target in required:
                    lang, platform, profile = target.split(":")
                    reports.append((target + ".json", _make_report(
                        self.bundle, language=lang, platform=platform, profile=profile, generated_at=self.now_iso
                    )))
                result = self._run_agg(Path(directory), reports, required)
                self.assertTrue(result["passed"], result["errors"])
                self.assertEqual(set(result["targets"]), set(required))


if __name__ == "__main__":
    unittest.main()
