#!/usr/bin/env python3
"""Run python3 mobile/ios/scripts/check_localization.py from the repository root.

Check ordinary single-line Chinese Swift literals against the app's string
catalog. For numeric interpolations other than collection counts, record the
Swift expression in NUMERIC_FORMATS. This scan does not type-check Swift or
verify whether a view renders its strings through a localization API.
"""

from collections import defaultdict
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "Talos/Localizable.xcstrings"
HAN = re.compile(r"[\u3400-\u9fff]")
FORMAT = re.compile(r"%(?:\d+\$)?(lld|llu|@|d|u|f)")
NUMERIC_FORMATS = {"project.sessionCount": "%lld", "minutes": "%lld", "store.active": "%lld", "duration": "%llu"}
EXCLUDED = {
    ("ComputerDirectory.swift", "笔记本"),  # Laptop name heuristic
    ("SettingsView.swift", "简体中文"),  # Language name shown verbatim
}


def literals(line):
    """Resolve escaped characters and balance interpolation parentheses."""
    index = 0
    while index < len(line):
        if line.startswith("//", index):
            return
        if line[index] != '"':
            index += 1
            continue
        index += 1
        key = ""
        while index < len(line) and line[index] != '"':
            if line.startswith("\\(", index):
                index += 2
                start = index
                depth = 1
                while index < len(line) and depth:
                    depth += (line[index] == "(") - (line[index] == ")")
                    index += 1
                expr = line[start:index - 1].strip()
                key += "%lld" if expr.endswith(".count") else NUMERIC_FORMATS.get(expr, "%@")
            elif line[index] == "\\" and index + 1 < len(line):
                key += json.loads('"' + line[index:index + 2] + '"')
                index += 2
            else:
                key += line[index]
                index += 1
        index += 1
        if HAN.search(key):
            yield key


def source_locations():
    locations = defaultdict(list)
    for folder in ("Sources", "Talos"):
        for path in sorted((ROOT / folder).rglob("*.swift")):
            for number, line in enumerate(path.read_text().splitlines(), start=1):
                if HAN.search(line):
                    for key in literals(line):
                        if (path.name, key) not in EXCLUDED:
                            locations[key].append(f"{path.relative_to(ROOT)}:{number}")
    return locations


def violations(locations, strings):
    for key in sorted(locations.keys() - strings.keys()):
        yield f"Missing {key!r} at {', '.join(locations[key])}"
    for key, entry in strings.items():
        for lang in ("en", "zh-Hans"):
            unit = entry.get("localizations", {}).get(lang, {}).get("stringUnit", {})
            value = unit.get("value", "")
            if unit.get("state") != "translated" or not value.strip() or (lang == "en" and HAN.search(value)):
                yield f"Incomplete {lang} translation for {key!r}"
            if FORMAT.findall(key) != FORMAT.findall(value):
                yield f"Placeholder mismatch for {key!r} in {lang}: {value!r}"


if __name__ == "__main__":
    strings = json.loads(CATALOG.read_text())["strings"]
    locations = source_locations()
    errors = list(violations(locations, strings))
    for key in sorted(strings.keys() - locations.keys()):
        print(f"Review unused key {key!r}")
    print(f"{len(locations)} Chinese source keys, {len(strings)} catalog entries, {len(errors)} errors")
    if errors:
        raise SystemExit("\n".join(errors))
