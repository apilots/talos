#!/usr/bin/env python3
"""Validate spec ownership and compute the next ID from current allocations."""

import argparse
from pathlib import Path
import re
import subprocess
import sys


TYPES = ("feat", "fix", "refactor", "docs")
SPEC_NAME = re.compile(r"(feat|fix|refactor|docs)-(\d{3})-[a-z0-9]+(?:-[a-z0-9]+)*")
ROW = re.compile(r"\| ((?:feat|fix|refactor|docs)-\d{3}) \| ([^|]+) \|")


def directory_id(name: str) -> str | None:
    match = SPEC_NAME.fullmatch(name)
    if match and int(match[2]) > 0:
        return f"{match[1]}-{match[2]}"
    return None


def previous_ids(root: Path, base: str) -> tuple[set[str], set[str]]:
    registry = subprocess.check_output(
        ["git", "show", f"{base}:spec/REGISTRY.md"], cwd=root, text=True
    )
    ids = {m[1] for line in registry.splitlines() if (m := ROW.match(line))}
    tree = subprocess.check_output(
        ["git", "ls-tree", "-r", "--name-only", "-z", base, "--", "spec/archive"],
        cwd=root,
    )
    retired = set()
    for path in tree.decode().split("\0"):
        parts = Path(path).parts
        if len(parts) >= 5 and (spec_id := directory_id(parts[3])):
            retired.add(spec_id)
    return ids | retired, retired


def inspect_registry(
    root: Path, previous: set[str], retired: set[str]
) -> tuple[set[str], list[str]]:
    errors = []
    rows = {}
    section = ""
    for line in (root / "REGISTRY.md").read_text().splitlines():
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
            rows[spec_id] = (section, reference)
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

    seen = set()
    for directory in sorted(directories):
        relative = directory.relative_to(root).as_posix()
        spec_id = directory_id(directory.name)
        if not spec_id:
            errors.append(f"Invalid spec directory: {relative}")
            continue
        if spec_id in seen:
            errors.append(f"Reused spec ID: {spec_id}")
        seen.add(spec_id)
        section, reference = rows.get(spec_id, ("", ""))
        if directory.parent == root:
            if section != "Active Specs" or not (
                reference == f"`{relative}`" or f"]({relative}/design.md)" in reference
            ):
                errors.append(f"Missing or incorrect active entry: {relative}")
        elif spec_id in rows:
            errors.append(f"Archived ID also allocated in registry: {spec_id}")
        if not (directory / "design.md").is_file():
            errors.append(f"Missing design: {relative}/design.md")
    for spec_id, (section, _) in rows.items():
        if section == "Active Specs" and spec_id not in seen:
            errors.append(f"Missing directory: {spec_id}")
    for spec_id in sorted(retired.intersection(rows)):
        errors.append(f"Retired spec ID returned to active use: {spec_id}")
    allocated = seen.union(rows)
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
    previous, retired = previous_ids(root, args.base) if args.base else (set(), set())
    ids, problems = inspect_registry(root / "spec", previous, retired)
    for problem in problems:
        print(problem, file=sys.stderr)
    if args.next and not problems:
        print(next_id(ids, args.next))
    sys.exit(bool(problems))
