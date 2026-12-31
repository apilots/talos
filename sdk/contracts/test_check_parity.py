"""Unit and negative tests for feat-076 S4 parity gate (sdk/contracts/check_parity.py)."""

from __future__ import annotations

import json
import subprocess
import sys
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import check_parity  # noqa: E402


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
    requests = {
        "target-isolation-and-logout": [history, events, ("POST", "/v1/auth/logout")],
        "history-and-timeline-resume": [history, events, ("GET", "/v1/sessions/demo/timeline/recovery")],
        "write-uncertain-reconcile": [("GET", "/v1/sessions/demo/active-turn")],
        "preview-cancel-and-range": [("POST", "/v1/file-previews"), ("POST", "/v1/file-previews/close")],
        "retry-admission": [("POST", "/v1/turns/retry")],
        "supported-relay-discovery": [("GET", "/v1/capabilities")],
    }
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
            {"scenario": sid, "passed": True, "errors": [], "traceCount": len(requests.get(sid, [])),
             "trace": [{"method": m, "path": p, "status": 200} for m, p in requests.get(sid, [])]}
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
    def test_bundle_digest_is_deterministic_and_sensitive_to_changes(self) -> None:
        first = check_parity.compute_bundle_info(REPO_ROOT, source_rev="rev-abc")
        second = check_parity.compute_bundle_info(REPO_ROOT, source_rev="rev-abc")
        self.assertEqual(first["bundleDigest"], second["bundleDigest"])
        self.assertTrue(first["bundleDigest"].startswith("sha256:"))
        self.assertEqual(first["inventorySummary"]["classificationPercent"], 100.0)
        self.assertIn("supported-relay-discovery", first["mandatoryScenarios"]["remote_client"])
        self.assertEqual(len(first["mandatoryScenarios"]["embedded"]), 4)

    def test_check_regen_clean_and_rejects_modified_or_untracked_files(self) -> None:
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

            # No-op generator that skips rewriting expected output must fail closed.
            skipped_gen = check_parity.check_clean_regeneration(
                repo,
                command=[sys.executable, "-c", "pass"],
                runs=2,
                verify_touched=["generated.txt"],
            )
            self.assertFalse(skipped_gen["passed"])
            self.assertTrue(any("did not rewrite expected generated file" in e for e in skipped_gen["errors"]))

            # Untracked new file produced by generator must fail closed.
            untracked_res = check_parity.check_clean_regeneration(
                repo,
                command=[sys.executable, "-c", "open('new_untracked.ts', 'w').write('x')"],
                runs=2,
            )
            self.assertFalse(untracked_res["passed"])
            self.assertTrue(any("untracked" in e for e in untracked_res["errors"]))
            (repo / "new_untracked.ts").unlink()

            # Modified tracked file produced by generator must fail closed.
            mod_res = check_parity.check_clean_regeneration(
                repo,
                command=[sys.executable, "-c", "open('generated.txt', 'w').write('drift\\n')"],
                runs=2,
            )
            self.assertFalse(mod_res["passed"])
            self.assertTrue(any("modified/deleted" in e for e in mod_res["errors"]))

            # Dirty tree before regeneration must fail closed.
            dirty_before = check_parity.check_clean_regeneration(
                repo, command=[sys.executable, "-c", "pass"], runs=1
            )
            self.assertFalse(dirty_before["passed"])
            self.assertTrue(any("not clean before regeneration" in e for e in dirty_before["errors"]))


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

    def test_current_contract_and_successful_special_transports(self) -> None:
        errors = []
        check_parity._compare_base(REPO_ROOT, "HEAD", self.bundle, errors)
        self.assertEqual(errors, [])
        trace = [
            {"method": "POST", "path": "/v1/app/request", "status": 200,
             "body": {"method": "config/delete", "params": {"nodeId": "mac", "path": "webSearch"}}},
            {"method": "GET", "path": "/v1/desktop/stream", "status": 101},
            {"method": "GET", "path": "/v1/file-previews/resources/demo/path/report.txt", "status": 206},
        ]
        for operation in ("config/delete", "transfer/appRequest", "stream/desktop", "transfer/filePreviewResource"):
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
                self.assertEqual(target["positiveOperations"]["discovery/capabilities"],
                                 {"supported-relay-discovery": "GET /v1/capabilities"})
            self.assertTrue(res["targets"]["typescript:web:remote_client"]["compatibleOlderClient"])
            self.assertEqual(len(res["exclusions"]), 1)

    def test_rejects_missing_target_and_missing_scenario(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            missing_sc = self.bundle["mandatoryScenarios"]["remote_client"][:-1]
            res = self._run_agg(
                tmp,
                [("rust.json", _make_report(self.bundle, scenarios=missing_sc, generated_at=self.now_iso))],
                ["rust:linux:remote_client", "swift:macos:remote_client"],
            )
            self.assertFalse(res["passed"])
            self.assertTrue(any("missing mandatory scenarios" in e for e in res["errors"]))
            self.assertTrue(any("Missing required target report: swift:macos:remote_client" in e for e in res["errors"]))

    def test_rejects_stale_revision_and_stale_timestamp(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            old_ts = (self.now - timedelta(hours=3)).isoformat().replace("+00:00", "Z")
            res = self._run_agg(
                tmp,
                [
                    (
                        "rust.json",
                        _make_report(
                            self.bundle,
                            clientRevision="00000000oldrev",
                            generated_at=old_ts,
                        ),
                    )
                ],
                ["rust:linux:remote_client"],
                max_age_seconds=600,
            )
            self.assertFalse(res["passed"])
            self.assertTrue(any("stale clientRevision" in e for e in res["errors"]))
            self.assertTrue(any("stale report age" in e for e in res["errors"]))

    def test_rejects_skipped_report_and_skipped_scenario(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            rep = _make_report(self.bundle, generated_at=self.now_iso, skipped=True)
            rep["results"][0]["skipped"] = True
            res = self._run_agg(tmp, [("rust.json", rep)], ["rust:linux:remote_client"])
            self.assertFalse(res["passed"])
            self.assertTrue(any("skipped reports are rejected" in e for e in res["errors"]))
            self.assertTrue(any("was skipped" in e for e in res["errors"]))

    def test_rejects_duplicate_target_and_duplicate_scenario(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            rep1 = _make_report(self.bundle, generated_at=self.now_iso)
            rep1["results"].append(dict(rep1["results"][0]))
            rep2 = _make_report(self.bundle, generated_at=self.now_iso)
            res = self._run_agg(
                tmp,
                [("rust1.json", rep1), ("rust2.json", rep2)],
                ["rust:linux:remote_client"],
            )
            self.assertFalse(res["passed"])
            self.assertTrue(any("duplicate scenario" in e for e in res["errors"]))
            self.assertTrue(any("duplicate report for target" in e for e in res["errors"]))

    def test_rejects_unsupported_versions(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            future_minor = {
                "major": self.bundle["protocolVersion"]["major"],
                "minor": self.bundle["protocolVersion"]["minor"] + 1,
            }
            rep = _make_report(
                self.bundle,
                contractVersion="s3-v999",
                protocol="unknown-proto",
                protocolVersion=future_minor,
                generated_at=self.now_iso,
            )
            res = self._run_agg(tmp, [("rust.json", rep)], ["rust:linux:remote_client"])
            self.assertFalse(res["passed"])
            self.assertTrue(any("unsupported contractVersion" in e for e in res["errors"]))
            self.assertTrue(any("unsupported protocol " in e for e in res["errors"]))
            self.assertTrue(any("unsupported protocolVersion" in e for e in res["errors"]))

    def test_rejects_digest_mismatch_and_non_eligible_coverage(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            rep = _make_report(
                self.bundle,
                bundleDigest="sha256:0000000000000000000000000000000000000000000000000000000000000000",
                coverageEligible=False,
                generated_at=self.now_iso,
            )
            res = self._run_agg(tmp, [("rust.json", rep)], ["rust:linux:remote_client"])
            self.assertFalse(res["passed"])
            self.assertTrue(any("bundleDigest mismatch" in e for e in res["errors"]))
            self.assertTrue(any("coverageEligible must be true" in e for e in res["errors"]))

    def test_rejects_invalid_exclusions(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            rep = _make_report(self.bundle, generated_at=self.now_iso)
            bad_exclusions = [
                # Required operation cannot be excluded
                {
                    "target": "rust:linux:remote_client",
                    "operation": "agent/create",
                    "owner": "sdk",
                    "reason": "attempting to skip required op",
                    "unsupportedTest": "test_none",
                },
                # Unknown operation
                {
                    "target": "rust:linux:remote_client",
                    "operation": "nonexistent/op",
                    "owner": "sdk",
                    "reason": "unknown",
                    "unsupportedTest": "test_none",
                },
                # Missing metadata on optional op
                {
                    "target": "rust:linux:remote_client",
                    "operation": "artifact/list",
                    "owner": "",
                    "reason": "missing owner and test",
                },
                # Attempting to exclude mandatory S3 scenario
                {
                    "target": "rust:linux:remote_client",
                    "scenario": "target-isolation-and-logout",
                    "owner": "sdk",
                    "reason": "forbidden",
                    "unsupportedTest": "none",
                },
            ]
            res = self._run_agg(
                tmp,
                [("rust.json", rep)],
                ["rust:linux:remote_client"],
                exclusions=bad_exclusions,
            )
            self.assertFalse(res["passed"])
            self.assertTrue(any("cannot exclude required operation" in e for e in res["errors"]))
            self.assertTrue(any("unknown operation" in e for e in res["errors"]))
            self.assertTrue(any("missing owner, unsupportedTest" in e for e in res["errors"]))
            self.assertTrue(any("mandatory S3 scenario" in e for e in res["errors"]))

    def test_cli_aggregate_fail_closed_and_pass_exit_codes(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            # Empty reports and missing file fail closed with exit code 1.
            rc_empty = check_parity.main(
                [
                    "--repo-root",
                    str(REPO_ROOT),
                    "aggregate",
                    "--expected-rev",
                    self.rev,
                    "--require",
                    "rust:linux:remote_client",
                ]
            )
            self.assertEqual(rc_empty, 1)

            rep_path = _write_json(
                tmp,
                "rust.json",
                _make_report(self.bundle, generated_at=self.now_iso),
            )
            out_path = tmp / "parity-report.json"
            rc_ok = check_parity.main(
                [
                    "--repo-root",
                    str(REPO_ROOT),
                    "aggregate",
                    "--expected-rev",
                    self.rev,
                    "--require",
                    "rust:linux:remote_client",
                    "--report",
                    str(rep_path),
                    "--out",
                    str(out_path),
                ]
            )
            self.assertEqual(rc_ok, 0)
            written = json.loads(out_path.read_text(encoding="utf-8"))
            self.assertTrue(written["passed"])
            self.assertEqual(written["bundleDigest"], self.bundle["bundleDigest"])


    def test_developer_vs_release_gate_modes_and_closed_failure_on_missing(self) -> None:
        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            dev_reports = [
                _write_json(
                    tmp,
                    "rust.json",
                    _make_report(self.bundle, language="rust", platform="linux", generated_at=self.now_iso),
                ),
                _write_json(
                    tmp,
                    "ts.json",
                    _make_report(self.bundle, language="typescript", platform="node-browser", generated_at=self.now_iso),
                ),
                _write_json(
                    tmp,
                    "swift.json",
                    _make_report(self.bundle, language="swift", platform="macos", generated_at=self.now_iso),
                ),
                _write_json(
                    tmp,
                    "kotlin.json",
                    _make_report(self.bundle, language="kotlin", platform="jvm", generated_at=self.now_iso),
                ),
            ]
            # Developer gate passes with the four runnable S3 smoke adapters.
            dev_ok = check_parity.aggregate_reports(
                REPO_ROOT,
                report_paths=dev_reports,
                required_targets=[],
                expected_rev=self.rev,
                now=self.now,
                gate_mode="developer",
            )
            self.assertTrue(dev_ok["passed"], dev_ok["errors"])
            self.assertEqual(dev_ok["gateMode"], "developer")

            # Developer gate fails closed when any of the four smoke reports is missing.
            dev_missing = check_parity.aggregate_reports(
                REPO_ROOT,
                report_paths=dev_reports[:2],
                required_targets=[],
                expected_rev=self.rev,
                now=self.now,
                gate_mode="developer",
            )
            self.assertFalse(dev_missing["passed"])
            self.assertTrue(
                any("Missing required target report: kotlin:jvm:remote_client" in e for e in dev_missing["errors"])
            )

            self.assertTrue(any("Missing required target report: rust:linux:remote_client" in e
                                for e in check_parity.aggregate_reports(
                                    REPO_ROOT, report_paths=dev_reports[1:], required_targets=[],
                                    expected_rev=self.rev, now=self.now, gate_mode="developer"
                                )["errors"]))

            # Release (Stage 7) hard gate fails closed on developer-only reports.
            rel_fail = check_parity.aggregate_reports(
                REPO_ROOT,
                report_paths=dev_reports,
                required_targets=[],
                expected_rev=self.rev,
                now=self.now,
                gate_mode="release",
            )
            self.assertFalse(rel_fail["passed"])
            self.assertEqual(rel_fail["gateMode"], "release")
            self.assertTrue(
                any("Missing required target report: typescript:electron:remote_client" in e for e in rel_fail["errors"])
            )

            # Release gate passes when full matrix is supplied.
            full_reports = dev_reports + [
                _write_json(
                    tmp,
                    "electron.json",
                    _make_report(self.bundle, language="typescript", platform="electron", generated_at=self.now_iso),
                ),
            ]
            rel_ok = check_parity.aggregate_reports(
                REPO_ROOT,
                report_paths=full_reports,
                required_targets=[],
                expected_rev=self.rev,
                now=self.now,
                gate_mode="release",
            )
            self.assertTrue(rel_ok["passed"], rel_ok["errors"])
            self.assertEqual(rel_ok["gateMode"], "release")

    def test_real_conformance_py_report_matches_aggregate_schema(self) -> None:
        import conformance

        with TemporaryDirectory() as tmp_dir:
            tmp = Path(tmp_dir)
            driver = tmp / "driver.py"
            driver.write_text(conformance.SELF_TEST_DRIVER, encoding="utf-8")
            report_path = tmp / "real-ts.json"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(HERE / "conformance.py"),
                    "--adapter",
                    f"{sys.executable} {driver} ok",
                    "--language",
                    "typescript",
                    "--platform",
                    "node-browser",
                    "--profile",
                    "remote_client",
                    "--source-rev",
                    self.rev,
                    "--client-rev",
                    self.rev,
                    "--report",
                    str(report_path),
                ],
                cwd=REPO_ROOT,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr or proc.stdout)
            agg = check_parity.aggregate_reports(
                REPO_ROOT,
                report_paths=[report_path],
                required_targets=["typescript:node-browser:remote_client"],
                expected_rev=self.rev,
                max_age_seconds=3600,
            )
            self.assertTrue(agg["passed"], agg["errors"])
            target = agg["targets"]["typescript:node-browser:remote_client"]
            self.assertEqual(target["bundleDigest"], self.bundle["bundleDigest"])
            self.assertEqual(target["passedScenarios"], self.bundle["mandatoryScenarios"]["remote_client"])


if __name__ == "__main__":
    unittest.main()
