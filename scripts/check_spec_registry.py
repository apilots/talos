#!/usr/bin/env python3
"""Validate spec ownership and compute the next ID from current allocations."""

import argparse
from dataclasses import dataclass, field
from pathlib import Path
import re
import subprocess
import sys


TYPES = ("feat", "fix", "refactor", "docs")
SPEC_NAME = re.compile(r"(feat|fix|refactor|docs)-(\d{3})-[a-z0-9]+(?:-[a-z0-9]+)*")
ROW = re.compile(r"\| ((?:feat|fix|refactor|docs)-\d{3}) \| ([^|]+) \|")
DESIGN_LINK = re.compile(r"^\[[^\]]+\]\(([^()\s]+)\)(?:\s|;|$)")


def directory_id(name: str) -> str | None:
    match = SPEC_NAME.fullmatch(name)
    if match and int(match[2]) > 0:
        return f"{match[1]}-{match[2]}"
    return None


@dataclass(frozen=True)
class RegistryBaseline:
    ids: set[str] = field(default_factory=set)
    directories: dict[str, Path] = field(default_factory=dict)
    reservations: dict[str, str] = field(default_factory=dict)


def read_baseline(root: Path, base: str) -> RegistryBaseline:
    registry = subprocess.check_output(
        ["git", "show", f"{base}:spec/REGISTRY.md"], cwd=root, text=True
    )
    ids = set()
    reservations = {}
    section = ""
    for line in registry.splitlines():
        line = line.strip()
        if line.startswith("## "):
            section = line[3:]
        if match := ROW.match(line):
            ids.add(match[1])
            if section == "Reserved IDs":
                reservations[match[1]] = match[2].strip()

    tree = subprocess.check_output(
        ["git", "ls-tree", "-r", "--name-only", "-z", base, "--", "spec"],
        cwd=root,
    )
    directories = {}
    for path in tree.decode().split("\0"):
        parts = Path(path).parts
        if len(parts) >= 5 and parts[1] == "archive":
            relative = Path(*parts[1:4])
        elif len(parts) >= 3:
            relative = Path(parts[1])
        else:
            continue
        if spec_id := directory_id(relative.name):
            directories[spec_id] = relative
    return RegistryBaseline(ids, directories, reservations)


def inspect_registry(
    root: Path, baseline: RegistryBaseline | None = None
) -> tuple[set[str], list[str]]:
    baseline = baseline or RegistryBaseline()
    errors = []
    rows = {}
    section = ""
    for line in (root / "REGISTRY.md").read_text().splitlines():
        line = line.strip()
        if line.startswith("## "):
            section = line[3:]
        if match := ROW.match(line):
            spec_id, reference = match.groups()
            if spec_id in rows:
                errors.append(f"Duplicate allocation: {spec_id}")
            if section not in {"Active Specs", "Reserved IDs"} or spec_id.endswith(
                "-000"
            ):
                errors.append(f"Invalid registry entry: {line}")
            rows[spec_id] = (section, reference.strip())
        elif section in {"Active Specs", "Reserved IDs"} and line.startswith("|"):
            first_cell = line.split("|")[1].strip()
            if first_cell != "ID" and not re.fullmatch(r":?-+:?", first_cell):
                errors.append(f"Invalid registry entry: {line}")

    directories = [p for p in root.iterdir() if p.is_dir() and p.name != "archive"]
    for year in (root / "archive").glob("*"):
        if year.is_dir():
            if not re.fullmatch(r"\d{4}", year.name):
                errors.append(f"Invalid archive year: {year.name}")
            directories.extend(p for p in year.iterdir() if p.is_dir())

    seen = {}
    for directory in sorted(directories):
        relative = directory.relative_to(root).as_posix()
        spec_id = directory_id(directory.name)
        if not spec_id:
            errors.append(f"Invalid spec directory: {relative}")
            continue
        if spec_id in seen:
            errors.append(f"Reused spec ID: {spec_id}")
        seen[spec_id] = Path(relative)
        section, reference = rows.get(spec_id, ("", ""))
        if directory.parent == root:
            link = DESIGN_LINK.match(reference)
            if section != "Active Specs" or not (
                reference == f"`{relative}`" or (link and link[1] == f"{relative}/design.md")
            ):
                errors.append(f"Missing or incorrect active entry: {relative}")
        elif spec_id in rows:
            errors.append(f"Archived ID also allocated in registry: {spec_id}")
        if not (directory / "design.md").is_file():
            errors.append(f"Missing design: {relative}/design.md")
    for spec_id, (section, _) in rows.items():
        if section == "Active Specs" and spec_id not in seen:
            errors.append(f"Missing directory: {spec_id}")
    for spec_id, original in sorted(baseline.directories.items()):
        current = seen.get(spec_id)
        if original.parts[0] == "archive" and spec_id in rows:
            errors.append(f"Retired spec ID returned to active use: {spec_id}")
        if current is None:
            errors.append(f"Missing allocated spec directory for {spec_id}")
        elif current != original and (original.parts[0] == "archive" or current.name != original.name):
            errors.append(f"Changed spec directory for {spec_id}")

    for spec_id, owner in sorted(baseline.reservations.items()):
        if spec_id in rows and rows[spec_id] != ("Reserved IDs", owner):
            errors.append(f"Changed reservation owner for {spec_id}")
        elif spec_id in seen:
            errors.append(f"Reserved spec ID used for a directory: {spec_id}")

    allocated = seen.keys() | rows.keys()
    previous = baseline.ids | baseline.directories.keys() | baseline.reservations.keys()
    for spec_id in sorted(previous - allocated):
        errors.append(f"Removed spec allocation: {spec_id}")
    return allocated, errors


def next_id(allocated: set[str], kind: str) -> str:
    highest = max(
        (int(i.split("-")[1]) for i in allocated if i.startswith(kind + "-")), default=0
    )
    if highest == 999:
        raise ValueError(f"No three-digit {kind} IDs remain")
    return f"{kind}-{highest + 1:03}"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="Compare allocations with this Git revision")
    parser.add_argument("--next", choices=TYPES, help="Print the next available ID")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    baseline = read_baseline(root, args.base) if args.base else None
    ids, problems = inspect_registry(root / "spec", baseline)
    for problem in problems:
        print(problem, file=sys.stderr)
    if args.next and not problems:
        print(next_id(ids, args.next))
    sys.exit(bool(problems))
