from pathlib import Path
import tempfile
import unittest

from check_spec_registry import inspect_registry, next_id


class RegistryTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.root = Path(fixture.name)
        self.name = "feat-001-test"
        (self.root / self.name).mkdir()
        (self.root / self.name / "design.md").touch()
        self.registry = (
            "## Active Specs\n"
            "| feat-001 | [Example](feat-001-test/design.md) | active |\n"
            "## Reserved IDs\n| feat-002 | External | Already allocated |\n"
            "## Archived Specs\n"
        )

    def errors(self):
        (self.root / "REGISTRY.md").write_text(self.registry)
        return inspect_registry(self.root, set(), set())[1]

    def test_includes_reserved_ids_in_next_allocation(self):
        self.assertEqual(self.errors(), [])
        ids, _ = inspect_registry(self.root, set(), set())
        self.assertEqual(next_id(ids, "feat"), "feat-003")
        self.assertEqual(next_id(ids, "fix"), "fix-001")

    def test_rejects_reusing_an_archived_id(self):
        archive = self.root / "archive/2026/feat-001-other"
        archive.mkdir(parents=True)
        (archive / "design.md").touch()
        self.assertTrue(self.errors())

    def test_rejects_missing_design_or_wrong_registry_path(self):
        (self.root / self.name / "design.md").unlink()
        self.assertTrue(self.errors())
        (self.root / self.name / "design.md").touch()
        self.registry = self.registry.replace("test/design.md", "wrong/design.md")
        self.assertTrue(self.errors())

    def test_rejects_unregistered_or_malformed_directories(self):
        (self.root / "feat-003-invalid_Name").mkdir()
        self.assertTrue(self.errors())

    def test_rejects_malformed_reservation_without_a_directory(self):
        self.registry = self.registry.replace("feat-002", "feat-02")
        self.assertTrue(self.errors())

    def test_reservation_must_survive_registry_changes(self):
        self.registry = self.registry.replace(
            "| feat-002 | External | Already allocated |\n", ""
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(self.root, {"feat-002"}, set())
        self.assertIn("Removed spec allocation: feat-002", errors)

    def test_past_archive_cannot_be_replaced_by_an_active_spec_with_the_same_id(self):
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(self.root, {"feat-001"}, {"feat-001"})
        self.assertIn("Retired spec ID returned to active use: feat-001", errors)

    def test_accepts_archiving_without_reallocating(self):
        archive = self.root / "archive/2026"
        archive.mkdir(parents=True)
        (self.root / self.name).rename(archive / self.name)
        self.registry = self.registry.replace(
            "| feat-001 | [Example](feat-001-test/design.md) | active |\n", ""
        )
        self.assertEqual(self.errors(), [])

    def test_detects_duplicate_allocations_in_registry(self):
        self.registry += "| feat-002 | `archive/2026/feat-002-old` | archived |\n"
        self.assertTrue(self.errors())
