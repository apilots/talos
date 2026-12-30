import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch

from nightly import SUFFIXES, eligible_version, manifest, plan, stamp


class NightlyTest(unittest.TestCase):
    @patch.dict(os.environ, GITHUB_RUN_ID="42", GITHUB_SHA="original", GITHUB_REPOSITORY="example/test")
    @patch("nightly.subprocess.check_output")
    def test_retry_uses_run_creation_date_and_rechecks_published_releases(self, query):
        snapshot = "0.1.25-SNAPSHOT"
        cached = "0.1.25-nightly.20261229"
        run = json.dumps(dict(head_sha="original", created_at="2026-12-28T23:30:00Z",
                              run_started_at="2026-12-30T03:00:00Z"))
        earlier = dict(tag_name="0.1.25-nightly.20261228", target_commitish="prior",
                       prerelease=True, draft=False)
        published = json.dumps(earlier)
        newer = json.dumps(dict(earlier, tag_name="0.1.25-nightly.20261230", target_commitish="later"))
        query.side_effect = [run, published, "ahead\n", run, published, "ahead\n",
                             run, newer, run, "", json.dumps(dict(head_sha="different"))]
        self.assertEqual(eligible_version(snapshot), cached)
        self.assertEqual(eligible_version(snapshot, cached), cached)
        self.assertEqual(query.call_args_list[0], call(
            ["gh", "api", "repos/example/test/actions/runs/42"], text=True))
        self.assertFalse(any("heads/main" in str(args) for args in query.call_args_list))
        with self.assertRaisesRegex(SystemExit, "superseded"):
            eligible_version(snapshot, cached)
        with self.assertRaisesRegex(SystemExit, "inconsistent"):
            eligible_version(snapshot, "0.1.25-nightly.20261230")
        with self.assertRaisesRegex(SystemExit, "source"):
            eligible_version(snapshot, cached)

    @patch("nightly.github")
    def test_skip_unchanged_or_already_published_builds(self, compare):
        def candidate(*published):
            return plan("0.1.25-SNAPSHOT", "20261229", "new", published)

        yesterday = dict(tag_name="0.1.25-nightly.20261228", target_commitish="new",
                         prerelease=True, draft=False)
        self.assertIsNone(candidate(yesterday))
        today = "0.1.25-nightly.20261229"
        self.assertEqual(candidate(), today)
        previous = dict(yesterday, target_commitish="old")
        compare.return_value = "ahead"
        self.assertEqual(candidate(previous), today)
        compare.assert_called_once_with("compare/0.1.25-nightly.20261228...new?per_page=1", "--jq", ".status")
        for status in ("behind", "identical", "diverged"):
            compare.return_value = status
            with self.subTest(status=status):
                self.assertIsNone(candidate(previous))
        compare.reset_mock()
        self.assertIsNone(candidate(dict(previous, tag_name="0.1.26-nightly.20261228")))
        compare.assert_not_called()
        self.assertEqual(candidate(dict(yesterday, draft=True)), today)
        self.assertEqual(candidate(dict(yesterday, prerelease=False)), today)
        self.assertIsNone(candidate(dict(yesterday, tag_name=today, target_commitish="old")))
        self.assertIsNone(plan("0.1.25", "20261229", "new", []))
        with self.assertRaises(ValueError):
            stamp("0.1.26-SNAPSHOT", today)

    @patch("nightly.github", return_value="ahead")
    def test_published_stable_and_unsorted_nightlies(self, compare):
        def release(tag, draft=False):
            return dict(tag_name=tag, target_commitish="prior", prerelease=not tag.startswith("v"), draft=draft)

        def candidate(*releases):
            return plan("0.1.11-SNAPSHOT", "20261229", "new", releases)

        for tag in ("v0.1.11", "v0.1.11-1", "v0.2.0"):
            with self.subTest(tag=tag):
                self.assertIsNone(candidate(release(tag)))
        compare.assert_not_called()
        self.assertEqual(candidate(release("0.1.9-nightly.20261228"), release("v0.1.10"),
                                   release("0.1.10-nightly.20261227"), release("v0.1.11", draft=True),
                                   release("0.1.8-nightly.20261226")), "0.1.11-nightly.20261229")
        compare.assert_called_once_with("compare/0.1.10-nightly.20261227...new?per_page=1", "--jq", ".status")

    def test_retry_downloads_all_platforms_from_the_same_run(self):
        workflow = Path(".github/workflows/nightly.yml").read_text()
        build, publish = workflow.split("\n  publish:")
        self.assertIn("fail-fast: false", build)
        self.assertIn("name: nightly-${{ matrix.runner }}", build)
        self.assertIn("run-id: ${{ github.run_id }}", publish)
        self.assertIn("github-token: ${{ github.token }}", publish)
        self.assertIn("pattern: nightly-*", publish)
        self.assertIn("merge-multiple: true", publish)
        self.assertIn('nightly.py verify-publish "$VERSION"', publish)
        self.assertIn('--target "$GITHUB_SHA"', publish)

    def test_manifest_requires_every_desktop_asset(self):
        version = "0.1.25-nightly.20261229"
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            # A failed macOS job leaves both Linux builds available.
            for suffix in SUFFIXES[1:]:
                (directory / f"Talos-Desktop-{version}-{suffix}").write_bytes(b"abc")
            with self.assertRaises(FileNotFoundError):
                manifest(directory, version, "source")
            (directory / f"Talos-Desktop-{version}-{SUFFIXES[0]}").write_bytes(b"abc")
            manifest(directory, version, "source")
            data = json.loads((directory / "manifest.json").read_text())
            self.assertEqual(data["tag"], version)
            self.assertEqual(len(data["assets"]), 5)
            self.assertEqual(data["assets"][0]["size"], 3)
            self.assertEqual(data["assets"][0]["sha256"],
                             "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
