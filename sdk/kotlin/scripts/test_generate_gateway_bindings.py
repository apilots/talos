#!/usr/bin/env python3
"""Verify Kotlin binding generation is reproducible."""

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
    def test_two_generations_are_byte_identical(self) -> None:
        with tempfile.TemporaryDirectory(dir=SCRIPT.parent) as tmp:
            first = Path(tmp) / "first.kt"
            second = Path(tmp) / "second.kt"
            subprocess.run([sys.executable, str(SCRIPT), "--output", str(first)], check=True)
            subprocess.run([sys.executable, str(SCRIPT), "--output", str(second)], check=True)
            self.assertEqual(first.read_bytes(), second.read_bytes())
            self.assertEqual(first.read_bytes(), GENERATED.read_bytes())


if __name__ == "__main__":
    unittest.main()
