#!/usr/bin/env python3
"""Tests for deterministic Kotlin binding generation and drift/removal detection."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "generate_gateway_bindings.py"
GENERATED = (
    Path(__file__).resolve().parents[1]
    / "src"
    / "main"
    / "kotlin"
    / "love"
    / "talos"
    / "sdk"
    / "generated"
    / "GatewayHttpBindings.kt"
)


class GenerateGatewayBindingsTest(unittest.TestCase):
    def test_checked_in_output_matches_generator(self) -> None:
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--check"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Verified 106 Kotlin Gateway HTTP bindings", result.stdout)

    def test_two_generations_are_byte_identical(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            first = Path(tmp) / "first.kt"
            second = Path(tmp) / "second.kt"
            subprocess.run([sys.executable, str(SCRIPT), "--output", str(first)], check=True)
            subprocess.run([sys.executable, str(SCRIPT), "--output", str(second)], check=True)
            self.assertEqual(first.read_bytes(), second.read_bytes())
            self.assertEqual(first.read_bytes(), GENERATED.read_bytes())

    def test_check_fails_when_binding_is_removed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tampered = Path(tmp) / "GatewayHttpBindings.kt"
            lines = GENERATED.read_text(encoding="utf-8").splitlines(keepends=True)
            filtered = [line for line in lines if "SESSION_SIDE_CHAT" not in line]
            self.assertLess(len(filtered), len(lines))
            tampered.write_text("".join(filtered), encoding="utf-8")

            result = subprocess.run(
                [sys.executable, str(SCRIPT), "--check", "--output", str(tampered)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("out of date", result.stderr)


if __name__ == "__main__":
    unittest.main()
