import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from nightly import SUFFIXES, eligible_version, manifest, plan, stamp, verify_source


class NightlyTest(unittest.TestCase):
    @patch.dict(os.environ, GITHUB_RUN_ATTEMPT="1", GITHUB_REPOSITORY="example/test", GITHUB_SHA="old")
    @patch("nightly.subprocess.check_output")
    def test_reject_stale_reruns(self, query):
        verify_source()
        query.assert_not_called()
        os.environ["GITHUB_RUN_ATTEMPT"] = "2"
        query.return_value = "old\n"
        verify_source()
        query.return_value = "new\n"
        with self.assertRaisesRegex(SystemExit, "main has advanced"):
            verify_source()

    @patch.dict(os.environ, GITHUB_RUN_ATTEMPT="2", GITHUB_REPOSITORY="example/test", GITHUB_SHA="same")
    @patch("nightly.datetime")
    @patch("nightly.subprocess.check_output")
    def test_recheck_cached_plan_before_publication(self, query, clock):
        snapshot = "0.1.25-SNAPSHOT"
        cached = "0.1.25-nightly.20261229"
        published = json.dumps(dict(tag_name="0.1.25-nightly.20261230", target_commitish="same",
                                    prerelease=True, draft=False))
        clock.now.return_value.strftime.return_value = "20261229"
        query.side_effect = ["same", "", "same", published, "same", ""]
        self.assertEqual(eligible_version(snapshot, cached), cached)
        with self.assertRaisesRegex(SystemExit, "already published"):
            eligible_version(snapshot, cached)
        clock.now.return_value.strftime.return_value = "20261230"
        with self.assertRaisesRegex(SystemExit, "expired"):
            eligible_version(snapshot, cached)

    def test_skip_unchanged_or_already_published_builds(self):
        def candidate(*published):
            return plan("0.1.25-SNAPSHOT", "20261229", "new", published)

        yesterday = dict(tag_name="0.1.25-nightly.20261228", target_commitish="new",
                         prerelease=True, draft=False)
        self.assertIsNone(candidate(yesterday))
        today = "0.1.25-nightly.20261229"
        self.assertEqual(candidate(), today)
        self.assertEqual(candidate(dict(yesterday, target_commitish="old")), today)
        self.assertEqual(candidate(dict(yesterday, draft=True)), today)
        self.assertEqual(candidate(dict(yesterday, prerelease=False)), today)
        self.assertIsNone(candidate(dict(yesterday, tag_name=today, target_commitish="old")))
        self.assertIsNone(plan("0.1.25", "20261229", "new", []))
        with self.assertRaises(ValueError):
            stamp("0.1.26-SNAPSHOT", today)

    def test_manifest_requires_every_desktop_asset(self):
        version = "0.1.25-nightly.20261229"
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            with self.assertRaises(FileNotFoundError):
                manifest(directory, version, "source")
            for suffix in SUFFIXES:
                (directory / f"Talos-Desktop-{version}-{suffix}").write_bytes(b"abc")
            manifest(directory, version, "source")
            data = json.loads((directory / "manifest.json").read_text())
            self.assertEqual(data["tag"], version)
            self.assertEqual(len(data["assets"]), 5)
            self.assertEqual(data["assets"][0]["size"], 3)
            self.assertEqual(data["assets"][0]["sha256"],
                             "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
