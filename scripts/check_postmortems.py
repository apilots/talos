#!/usr/bin/env python3
"""Validate docs/postmortem/ entries and match changed repo paths to postmortems."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import re
import subprocess
import sys


POSTMORTEM_NAME = re.compile(r"(\d{3})-([a-z0-9]+(?:-[a-z0-9]+)*)\.md")
HEADING_H1 = re.compile(r"^#\s+(.+?)\s*$")
HEADING_H2 = re.compile(r"^##\s+(.+?)\s*$")
FENCE = re.compile(r"^(`{3,}|~{3,})")

REQUIRED_SECTIONS = (
    "Symptom",
    "Root Cause",
    "Bad vs. Good Pattern",
    "Automated Guard",
)


@dataclass(frozen=True)
class Postmortem:
    id: str
    filename: str
    title: str
    patterns: tuple[str, ...]


def validate_glob(pattern: str) -> str | None:
    if not pattern:
        return "empty path pattern"
    if "\x00" in pattern:
        return f"invalid path pattern (null byte): {pattern!r}"
    if pattern.startswith("/"):
        return f"path pattern must be repo-relative: {pattern!r}"
    parts = pattern.split("/")
    if any(part == ".." for part in parts):
        return f"path pattern cannot traverse parent directories: {pattern!r}"
    in_class = False
    index = 0
    while index < len(pattern):
        ch = pattern[index]
        if ch == "[" and not in_class:
            in_class = True
            if index + 1 < len(pattern) and pattern[index + 1] in ("!", "^"):
                index += 1
            if index + 1 < len(pattern) and pattern[index + 1] == "]":
                index += 1
        elif ch == "]" and in_class:
            in_class = False
        index += 1
    if in_class:
        return f"unclosed character class in path pattern: {pattern!r}"
    return None


def _glob_to_regex(pattern: str) -> re.Pattern[str]:
    normalized = pattern.replace("\\", "/")
    out: list[str] = ["^"]
    index = 0
    length = len(normalized)
    while index < length:
        if normalized[index : index + 3] == "**/":
            out.append("(?:.*/)?")
            index += 3
        elif normalized[index:] == "/**":
            out.append("(?:/.*)?")
            index += 3
        elif normalized[index : index + 2] == "**":
            out.append(".*")
            index += 2
        elif normalized[index] == "*":
            out.append("[^/]*")
            index += 1
        elif normalized[index] == "?":
            out.append("[^/]")
            index += 1
        elif normalized[index] == "[":
            end = index + 1
            if end < length and normalized[end] in ("!", "^"):
                end += 1
            if end < length and normalized[end] == "]":
                end += 1
            while end < length and normalized[end] != "]":
                end += 1
            if end >= length:
                out.append(re.escape("["))
                index += 1
            else:
                body = normalized[index + 1 : end]
                if body.startswith("!"):
                    body = "^" + body[1:]
                out.append(f"[{body}]")
                index = end + 1
        else:
            out.append(re.escape(normalized[index]))
            index += 1
    out.append("$")
    return re.compile("".join(out))


def match_glob(path: str, pattern: str) -> bool:
    normalized = path.replace("\\", "/")
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return _glob_to_regex(pattern).match(normalized) is not None


def _unquote(value: str) -> str:
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
        return value[1:-1]
    return value


def parse_frontmatter(text: str) -> tuple[dict[str, object], str, list[str]]:
    lines = text.splitlines()
    if not lines or lines[0].strip() != "---":
        return {}, text, ["missing YAML frontmatter opening '---'"]

    closing = None
    for idx in range(1, len(lines)):
        if lines[idx].strip() == "---":
            closing = idx
            break
    if closing is None:
        return {}, text, ["unclosed YAML frontmatter (missing closing '---')"]

    data: dict[str, object] = {}
    errors: list[str] = []
    current_list_key: str | None = None

    for line_no, raw in enumerate(lines[1:closing], start=2):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if stripped.startswith("- "):
            if current_list_key is None:
                errors.append(f"frontmatter line {line_no}: list item without a key")
                continue
            items = data.setdefault(current_list_key, [])
            assert isinstance(items, list)
            items.append(_unquote(stripped[2:]))
            continue
        if ":" not in raw:
            errors.append(f"frontmatter line {line_no}: expected 'key: value'")
            current_list_key = None
            continue
        key, _, rest = raw.partition(":")
        key = key.strip()
        value = rest.strip()
        if not key:
            errors.append(f"frontmatter line {line_no}: empty key")
            current_list_key = None
            continue
        if not value:
            data[key] = []
            current_list_key = key
        elif value.startswith("[") and value.endswith("]"):
            inner = value[1:-1].strip()
            data[key] = (
                [_unquote(part) for part in inner.split(",") if part.strip()]
                if inner
                else []
            )
            current_list_key = None
        else:
            data[key] = _unquote(value)
            current_list_key = None

    body = "\n".join(lines[closing + 1 :])
    return data, body, errors


def extract_title_and_sections(body: str) -> tuple[str, dict[str, str]]:
    title = ""
    sections: dict[str, list[str]] = {}
    current_section: str | None = None
    fence_char: str | None = None
    fence_len = 0

    for line in body.splitlines():
        stripped = line.lstrip()
        fence_match = FENCE.match(stripped)
        if fence_match:
            marker = fence_match.group(1)
            if fence_char is None:
                fence_char = marker[0]
                fence_len = len(marker)
            elif marker[0] == fence_char and len(marker) >= fence_len:
                fence_char = None
                fence_len = 0
            if current_section is not None:
                sections[current_section].append(line)
            continue

        if fence_char is None:
            if not title and (h1 := HEADING_H1.match(line)):
                title = h1.group(1).strip()
                continue
            if h2 := HEADING_H2.match(line):
                current_section = h2.group(1).strip()
                sections.setdefault(current_section, [])
                continue

        if current_section is not None:
            sections[current_section].append(line)

    return title, {name: "\n".join(lines).strip() for name, lines in sections.items()}


def inspect_postmortems(root: Path) -> tuple[list[Postmortem], list[str]]:
    errors: list[str] = []
    entries: list[Postmortem] = []

    if not root.is_dir():
        return entries, [f"Missing postmortem directory: {root}"]

    if not (root / "README.md").is_file():
        errors.append("Missing docs/postmortem/README.md")

    seen_ids: dict[str, str] = {}
    for child in sorted(root.iterdir()):
        if child.name == "README.md":
            continue
        if child.is_dir():
            errors.append(f"Unexpected subdirectory in postmortem registry: {child.name}")
            continue
        match = POSTMORTEM_NAME.fullmatch(child.name)
        if not match or int(match.group(1)) == 0:
            errors.append(
                f"Invalid postmortem filename (expected NNN-<slug>.md with NNN >= 001): {child.name}"
            )
            continue

        pm_id = match.group(1)
        if pm_id in seen_ids:
            errors.append(
                f"Duplicate postmortem ID {pm_id}: {seen_ids[pm_id]} and {child.name}"
            )
        else:
            seen_ids[pm_id] = child.name

        text = child.read_text(encoding="utf-8")
        meta, body, fm_errors = parse_frontmatter(text)
        for err in fm_errors:
            errors.append(f"{child.name}: {err}")

        raw_paths = meta.get("paths")
        patterns: list[str] = []
        if not isinstance(raw_paths, list) or not raw_paths:
            errors.append(f"{child.name}: frontmatter must define a non-empty 'paths' list")
        else:
            for item in raw_paths:
                if not isinstance(item, str):
                    errors.append(f"{child.name}: path pattern must be a string: {item!r}")
                    continue
                if glob_err := validate_glob(item):
                    errors.append(f"{child.name}: {glob_err}")
                else:
                    patterns.append(item)

        title, sections = extract_title_and_sections(body)
        if not title:
            errors.append(f"{child.name}: missing level-1 title ('# ...')")

        for required in REQUIRED_SECTIONS:
            if required not in sections:
                errors.append(f"{child.name}: missing required section '## {required}'")
            elif not sections[required]:
                errors.append(f"{child.name}: empty required section '## {required}'")

        entries.append(
            Postmortem(
                id=pm_id,
                filename=child.name,
                title=title or child.stem,
                patterns=tuple(patterns),
            )
        )

    return entries, errors


def next_postmortem_id(entries: list[Postmortem]) -> str:
    highest = max((int(entry.id) for entry in entries), default=0)
    if highest >= 999:
        raise ValueError("No three-digit postmortem IDs remain")
    return f"{highest + 1:03}"


def match_postmortems(
    entries: list[Postmortem], paths: list[str]
) -> list[tuple[Postmortem, list[str]]]:
    matches: list[tuple[Postmortem, list[str]]] = []
    for entry in entries:
        hit_paths = sorted(
            {
                path
                for path in paths
                if any(match_glob(path, pattern) for pattern in entry.patterns)
            }
        )
        if hit_paths:
            matches.append((entry, hit_paths))
    return matches


def changed_files_in_git(
    repo_root: Path, base: str, head: str | None = None
) -> list[str]:
    cmd = ["git", "diff", "--name-only", "-z", base]
    if head:
        cmd.append(head)
    output = subprocess.check_output(cmd, cwd=repo_root)
    return sorted({token.decode("utf-8") for token in output.split(b"\0") if token})


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--dir",
        type=Path,
        help="Path to the postmortem directory (defaults to docs/postmortem)",
    )
    parser.add_argument(
        "--next",
        action="store_true",
        help="Print the next available three-digit postmortem ID",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--match-changed",
        metavar="BASE",
        help="Match files changed since Git revision BASE (against --head or working tree)",
    )
    mode.add_argument(
        "--paths",
        nargs="+",
        metavar="PATH",
        help="Match the given repo-relative file paths against postmortem globs",
    )
    parser.add_argument(
        "--head",
        help="Optional Git head revision to pair with --match-changed",
    )
    args = parser.parse_args(argv)
    if args.head and not args.match_changed:
        parser.error("--head requires --match-changed")
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    repo_root = Path(__file__).resolve().parents[1]
    postmortem_dir = args.dir or (repo_root / "docs" / "postmortem")

    entries, problems = inspect_postmortems(postmortem_dir)
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        return 1

    if args.next:
        print(next_postmortem_id(entries))
        return 0

    if args.match_changed is not None or args.paths is not None:
        target_paths = (
            changed_files_in_git(repo_root, args.match_changed, args.head)
            if args.match_changed is not None
            else list(args.paths)
        )
        matched = match_postmortems(entries, target_paths)
        if not matched:
            print(f"No matching postmortems ({len(target_paths)} path(s) checked).")
            return 0
        print(f"Matched {len(matched)} postmortem(s) for {len(target_paths)} path(s):")
        for entry, hits in matched:
            print(f"- docs/postmortem/{entry.filename}: {entry.title}")
            for hit in hits:
                print(f"    matched: {hit}")
        return 0

    print(f"postmortem check passed ({len(entries)} entry/entries validated)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
