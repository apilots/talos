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
ROW = re.compile(
    r"\|\s*((?:feat|fix|refactor|docs)-\d{3})\s*\|\s*(?=[^|\s])"
    r"((?:\\.|[^|\\])+?)\s*\|"
)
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

    def with_upstream(self, upstream: "RegistryBaseline") -> "RegistryBaseline":
        # An integrated upstream allocation takes precedence over a draft branch's claim.
        return RegistryBaseline(
            ids=self.ids | upstream.ids,
            directories={
                spec_id: path
                for spec_id, path in self.directories.items()
                if spec_id not in upstream.ids
            } | upstream.directories,
            reservations={
                spec_id: owner
                for spec_id, owner in self.reservations.items()
                if spec_id not in upstream.ids
            } | upstream.reservations,
        )


def files_at_revision(root: Path, rev: str) -> set[Path]:
    tree = subprocess.check_output(
        ["git", "ls-tree", "-r", "--name-only", "-z", rev, "--", "spec"],
        cwd=root,
    )
    return {
        Path(path).relative_to("spec") for path in tree.decode().split("\0") if path
    }


def read_registry(root: Path, rev: str) -> str:
    return subprocess.check_output(
        ["git", "show", f"{rev}:spec/REGISTRY.md"], cwd=root, text=True
    )


def read_baseline(root: Path, base: str) -> RegistryBaseline:
    registry = read_registry(root, base)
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

    directories = {}
    for path in sorted(files_at_revision(root, base)):
        parts = path.parts
        if len(parts) >= 4 and parts[0] == "archive":
            relative = Path(*parts[:3])
        elif len(parts) >= 2:
            relative = Path(parts[0])
        else:
            continue
        if spec_id := directory_id(relative.name):
            directories[spec_id] = relative
    return RegistryBaseline(ids, directories, reservations)


def inspect_registry(
    root: Path, baseline: RegistryBaseline | None = None
) -> tuple[set[str], list[str]]:
    directories = [path.relative_to(root) for path in root.iterdir() if path.is_dir()]
    for path in (root / "archive").glob("*"):
        if path.is_dir():
            directories.append(path.relative_to(root))
            directories.extend(child.relative_to(root) for child in path.iterdir() if child.is_dir())
    return inspect_spec(
        (root / "REGISTRY.md").read_text(),
        set(directories),
        {path for path in directories if (root / path / "design.md").is_file()},
        baseline or RegistryBaseline(),
    )


def inspect_revision(
    root: Path, rev: str, baseline: RegistryBaseline | None = None
) -> tuple[set[str], list[str]]:
    files = files_at_revision(root, rev)
    directories = {parent for file in files for parent in file.parents if parent.parts}
    return inspect_spec(
        read_registry(root, rev),
        directories,
        {path.parent for path in files if path.name == "design.md"},
        baseline or RegistryBaseline(),
    )


def inspect_spec(
    registry: str, directories: set[Path], designs: set[Path], baseline: RegistryBaseline
) -> tuple[set[str], list[str]]:
    errors = []
    rows = {}
    section = ""
    for line in registry.splitlines():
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

    seen = {}
    for directory in sorted(directories):
        parts = directory.parts
        archived = parts[0] == "archive"
        if archived and len(parts) == 2 and not re.fullmatch(r"\d{4}", parts[1]):
            errors.append(f"Invalid archive year: {parts[1]}")
        if len(parts) != (3 if archived else 1):
            continue
        relative = directory.as_posix()
        spec_id = directory_id(directory.name)
        if not spec_id:
            errors.append(f"Invalid spec directory: {relative}")
            continue
        if spec_id in seen:
            errors.append(f"Reused spec ID: {spec_id}")
        seen[spec_id] = Path(relative)
        section, reference = rows.get(spec_id, ("", ""))
        if section == "Reserved IDs":
            errors.append(f"Reserved spec ID also has a directory: {spec_id}")
        elif not archived:
            link = DESIGN_LINK.match(reference)
            if section != "Active Specs" or not (
                reference == f"`{relative}`" or (link and link[1] == f"{relative}/design.md")
            ):
                errors.append(f"Missing or incorrect active entry: {relative}")
        elif spec_id in rows:
            errors.append(f"Archived ID also allocated in registry: {spec_id}")
        if directory not in designs:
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
        section, reference = rows.get(spec_id, ("", ""))
        if section == "Reserved IDs" and reference != owner:
            errors.append(f"Changed reservation owner for {spec_id}")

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
    parser.add_argument("--upstream", help="Honor allocations in this integrated upstream revision")
    parser.add_argument("--head", help="Validate this Git revision instead of the working tree")
    parser.add_argument("--next", choices=TYPES, help="Print the next available ID")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    baseline = read_baseline(root, args.base) if args.base else RegistryBaseline()
    if args.upstream:
        baseline = baseline.with_upstream(read_baseline(root, args.upstream))
    if args.head:
        ids, problems = inspect_revision(root, args.head, baseline)
    else:
        ids, problems = inspect_registry(root / "spec", baseline)
    for problem in problems:
        print(problem, file=sys.stderr)
    if args.next and not problems:
        print(next_id(ids, args.next))
    sys.exit(bool(problems))
