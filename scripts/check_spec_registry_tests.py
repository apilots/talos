from pathlib import Path
import tempfile
import unittest

from check_spec_registry import RegistryBaseline, inspect_registry, next_id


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
        return inspect_registry(self.root)[1]

    def test_includes_reserved_ids_in_next_allocation(self):
        self.assertEqual(self.errors(), [])
        ids, _ = inspect_registry(self.root)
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

    def test_reads_indented_reservations(self):
        self.registry = self.registry.replace("| feat-002", "  | feat-002")
        (self.root / "REGISTRY.md").write_text(self.registry)
        ids, errors = inspect_registry(self.root)
        self.assertEqual(errors, [])
        self.assertEqual(next_id(ids, "feat"), "feat-003")

    def test_rejects_malformed_active_markdown_link(self):
        self.registry = self.registry.replace(
            "[Example](feat-001-test/design.md)", "`](feat-001-test/design.md)`"
        )
        self.assertTrue(self.errors())

    def test_rejects_unregistered_or_malformed_directories(self):
        (self.root / "feat-003-invalid_Name").mkdir()
        self.assertTrue(self.errors())

    def test_rejects_malformed_reservation_without_a_directory(self):
        self.registry = self.registry.replace("feat-002", "feat-02")
        self.assertTrue(self.errors())

    def test_rejects_a_blank_reservation_owner(self):
        self.registry = self.registry.replace("External", "   ")
        self.assertTrue(self.errors())

    def test_compares_the_entire_escaped_reservation_owner(self):
        owner = r"Team \| Alpha"
        baseline = RegistryBaseline(reservations={"feat-002": owner})
        self.registry = self.registry.replace("External", owner)
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(self.root, baseline)
        self.assertEqual(errors, [])

        (self.root / "REGISTRY.md").write_text(self.registry.replace("Alpha", "Beta"))
        _, errors = inspect_registry(self.root, baseline)
        self.assertIn("Changed reservation owner for feat-002", errors)

    def test_rejects_removing_a_reservation_without_a_design(self):
        self.registry = self.registry.replace(
            "| feat-002 | External | Already allocated |\n", ""
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root, RegistryBaseline(reservations={"feat-002": "External"})
        )
        self.assertIn("Removed spec allocation: feat-002", errors)

    def test_past_archive_cannot_be_replaced_by_an_active_spec_with_the_same_id(self):
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root,
            RegistryBaseline(directories={"feat-001": Path("archive/2026/feat-001-test")}),
        )
        self.assertIn("Retired spec ID returned to active use: feat-001", errors)

    def test_rejects_reassigning_an_archived_directory(self):
        archive = self.root / "archive/2026/feat-002-replacement"
        archive.mkdir(parents=True)
        (archive / "design.md").touch()
        self.registry = self.registry.replace(
            "| feat-002 | External | Already allocated |\n", ""
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root,
            RegistryBaseline(directories={"feat-002": Path("archive/2026/feat-002-original")}),
        )
        self.assertIn("Changed spec directory for feat-002", errors)

    def test_rejects_reassigning_a_reserved_owner(self):
        self.registry = self.registry.replace("External", "Other")
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root, RegistryBaseline(reservations={"feat-002": "External"})
        )
        self.assertIn("Changed reservation owner for feat-002", errors)

    def test_rejects_reassigning_an_active_directory(self):
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root, RegistryBaseline(directories={"feat-001": Path("feat-001-original")})
        )
        self.assertIn("Changed spec directory for feat-001", errors)

    def test_integrated_upstream_replaces_only_colliding_draft_allocations(self):
        (self.root / "REGISTRY.md").write_text(self.registry)
        branch = RegistryBaseline(
            ids={"feat-001", "feat-003"},
            directories={"feat-001": Path("feat-001-draft")},
            reservations={"feat-003": "Other draft"},
        )
        upstream = RegistryBaseline(
            ids={"feat-001"},
            directories={"feat-001": Path(self.name)},
        )
        _, errors = inspect_registry(self.root, branch.with_upstream(upstream))
        self.assertEqual(errors, ["Removed spec allocation: feat-003"])

    def test_accepts_promoting_a_reservation_to_active(self):
        design = self.root / "feat-002-planned"
        design.mkdir()
        (design / "design.md").touch()
        self.registry = self.registry.replace(
            "## Reserved IDs\n| feat-002 | External | Already allocated |",
            "| feat-002 | [Planned](feat-002-planned/design.md) | active |\n"
            "## Reserved IDs",
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        ids, errors = inspect_registry(
            self.root, RegistryBaseline(reservations={"feat-002": "External"})
        )
        self.assertEqual(errors, [])
        self.assertEqual(next_id(ids, "feat"), "feat-003")

    def test_accepts_moving_a_reservation_directly_to_archive(self):
        design = self.root / "archive/2026/feat-002-planned"
        design.mkdir(parents=True)
        (design / "design.md").touch()
        self.registry = self.registry.replace(
            "| feat-002 | External | Already allocated |\n", ""
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        ids, errors = inspect_registry(
            self.root, RegistryBaseline(reservations={"feat-002": "External"})
        )
        self.assertEqual(errors, [])
        self.assertEqual(next_id(ids, "feat"), "feat-003")

    def test_rejects_directory_while_an_id_is_still_reserved(self):
        design = self.root / "feat-002-planned"
        design.mkdir()
        (design / "design.md").touch()
        self.assertIn("Reserved spec ID also has a directory: feat-002", self.errors())

    def test_accepts_aligned_markdown_tables(self):
        self.registry = self.registry.replace(
            "| feat-001 | [Example](feat-001-test/design.md) |",
            "|   feat-001    |    [Example](feat-001-test/design.md)  |",
        ).replace(
            "| feat-002 | External |",
            "|   feat-002    |  External     |",
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        ids, errors = inspect_registry(
            self.root, RegistryBaseline(reservations={"feat-002": "External"})
        )
        self.assertEqual(errors, [])
        self.assertEqual(next_id(ids, "feat"), "feat-003")

    def test_rejects_replacing_an_active_design_with_a_reservation(self):
        (self.root / self.name / "design.md").unlink()
        (self.root / self.name).rmdir()
        self.registry = self.registry.replace(
            "| feat-001 | [Example](feat-001-test/design.md) | active |\n"
            "## Reserved IDs\n",
            "## Reserved IDs\n| feat-001 | Replacement | Reserved |\n",
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root, RegistryBaseline(directories={"feat-001": Path(self.name)})
        )
        self.assertIn("Missing allocated spec directory for feat-001", errors)

    def test_accepts_archiving_without_reallocating(self):
        archive = self.root / "archive/2026"
        archive.mkdir(parents=True)
        (self.root / self.name).rename(archive / self.name)
        self.registry = self.registry.replace(
            "| feat-001 | [Example](feat-001-test/design.md) | active |\n", ""
        )
        (self.root / "REGISTRY.md").write_text(self.registry)
        _, errors = inspect_registry(
            self.root, RegistryBaseline(directories={"feat-001": Path(self.name)})
        )
        self.assertEqual(errors, [])

    def test_detects_duplicate_allocations_in_registry(self):
        self.registry += "| feat-002 | `archive/2026/feat-002-old` | archived |\n"
        self.assertTrue(self.errors())
