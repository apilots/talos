#!/usr/bin/env python3
"""Validate docs/postmortem/ entries and match changed repo paths to postmortems."""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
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
class PostmortemBaseline:
    ids: dict[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class Postmortem:
    id: str
    filename: str
    title: str
    matchers: tuple[re.Pattern[str], ...]


def normalize_repo_path(path: str) -> str:
    normalized = path.replace("\\", "/")
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return normalized


def compile_glob(pattern: str) -> re.Pattern[str]:
    """Validate and compile a repo-relative glob supporting only '*', '?', and '**'."""
    if not pattern:
        raise ValueError("empty path pattern")
    if "\x00" in pattern:
        raise ValueError(f"invalid path pattern (null byte): {pattern!r}")
    if pattern.startswith("/"):
        raise ValueError(f"path pattern must be repo-relative: {pattern!r}")
    normalized = normalize_repo_path(pattern)
    if not normalized:
        raise ValueError(f"empty path pattern: {pattern!r}")
    if normalized.startswith("/"):
        raise ValueError(f"path pattern must be repo-relative: {pattern!r}")
    if any(part == ".." for part in normalized.split("/")):
        raise ValueError(
            f"path pattern cannot traverse parent directories: {pattern!r}"
        )
    if "[" in normalized or "]" in normalized:
        raise ValueError(
            f"unsupported character-class syntax in path pattern: {pattern!r} "
            "(only '*', '?', and '**' are supported)"
        )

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
        else:
            out.append(re.escape(normalized[index]))
            index += 1
    out.append("$")
    return re.compile("".join(out))


def _parse_list_item(raw_value: str, line_no: int) -> tuple[str | None, str | None]:
    value = raw_value.strip()
    if not value:
        return None, f"frontmatter line {line_no}: empty list item"
    if value[0] in ("'", '"'):
        quote = value[0]
        if len(value) < 2 or value[-1] != quote or quote in value[1:-1]:
            return (
                None,
                f"frontmatter line {line_no}: malformed quoted value or trailing content "
                "(inline comments are not supported)",
            )
        inner = value[1:-1]
        if not inner:
            return None, f"frontmatter line {line_no}: empty list item"
        return inner, None
    if "#" in value:
        return (
            None,
            f"frontmatter line {line_no}: inline comments are not supported in list items",
        )
    if any(ch.isspace() for ch in value):
        return (
            None,
            f"frontmatter line {line_no}: unquoted whitespace is not supported in list items",
        )
    return value, None


def _parse_scalar(raw_value: str, line_no: int) -> tuple[str | None, str | None]:
    value = raw_value.strip()
    if value[0] in ("'", '"'):
        quote = value[0]
        if len(value) < 2 or value[-1] != quote or quote in value[1:-1]:
            return (
                None,
                f"frontmatter line {line_no}: malformed quoted scalar or trailing content",
            )
        return value[1:-1], None
    if re.search(r"\s#", value):
        return (
            None,
            f"frontmatter line {line_no}: inline comments are not supported in scalar values",
        )
    return value, None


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
        if stripped == "-" or stripped.startswith("- "):
            if current_list_key is None:
                errors.append(f"frontmatter line {line_no}: list item without a key")
                continue
            item_val, err = _parse_list_item(stripped[1:], line_no)
            if err:
                errors.append(err)
                continue
            assert item_val is not None
            items = data.setdefault(current_list_key, [])
            assert isinstance(items, list)
            items.append(item_val)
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
        if key == "paths":
            if "paths" in data:
                errors.append(f"frontmatter line {line_no}: duplicate 'paths' block")
                current_list_key = None
            elif value:
                errors.append(
                    f"frontmatter line {line_no}: 'paths' must use a YAML block list "
                    "('- <pattern>' on subsequent lines)"
                )
                current_list_key = None
            else:
                data[key] = []
                current_list_key = key
            continue
        if not value:
            data[key] = []
            current_list_key = key
        else:
            scalar_val, err = _parse_scalar(value, line_no)
            if err:
                errors.append(err)
            else:
                data[key] = scalar_val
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


def read_baseline(
    repo_root: Path, base: str, rel_dir: str = "docs/postmortem"
) -> PostmortemBaseline:
    tree = subprocess.check_output(
        ["git", "ls-tree", "-r", "--name-only", "-z", base, "--", rel_dir],
        cwd=repo_root,
    )
    ids: dict[str, str] = {}
    prefix = rel_dir.rstrip("/")
    for raw_path in tree.decode("utf-8").split("\0"):
        if not raw_path:
            continue
        rel = Path(raw_path).relative_to(prefix)
        if len(rel.parts) != 1 or rel.name == "README.md":
            continue
        match = POSTMORTEM_NAME.fullmatch(rel.name)
        if match and int(match.group(1)) > 0:
            ids[match.group(1)] = rel.name
    return PostmortemBaseline(ids=ids)


def inspect_postmortems(
    root: Path, baseline: PostmortemBaseline | None = None
) -> tuple[list[Postmortem], list[str]]:
    errors: list[str] = []
    entries: list[Postmortem] = []
    base = baseline or PostmortemBaseline()

    if not root.is_dir():
        return entries, [f"Missing postmortem directory: {root}"]

    if not (root / "README.md").is_file():
        errors.append("Missing docs/postmortem/README.md")

    seen_ids: dict[str, str] = {}
    for child in sorted(root.iterdir()):
        if child.name == "README.md":
            continue
        if child.is_dir():
            errors.append(
                f"Unexpected subdirectory in postmortem registry: {child.name}"
            )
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
        matchers: list[re.Pattern[str]] = []
        if not isinstance(raw_paths, list) or not raw_paths:
            if not any("'paths'" in err for err in fm_errors):
                errors.append(
                    f"{child.name}: frontmatter must define a non-empty 'paths' list"
                )
        else:
            for item in raw_paths:
                if not isinstance(item, str):
                    errors.append(
                        f"{child.name}: path pattern must be a string: {item!r}"
                    )
                    continue
                try:
                    compiled = compile_glob(item)
                except ValueError as exc:
                    errors.append(f"{child.name}: {exc}")
                else:
                    matchers.append(compiled)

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
                matchers=tuple(matchers),
            )
        )

    for pm_id, original in sorted(base.ids.items()):
        current = seen_ids.get(pm_id)
        if current is None:
            errors.append(
                f"Removed postmortem ID {pm_id} ({original}): IDs cannot be deleted or reused"
            )
        elif current != original:
            errors.append(
                f"Reassigned postmortem ID {pm_id}: expected {original}, found {current}"
            )

    return entries, errors


def next_postmortem_id(
    entries: list[Postmortem], baseline: PostmortemBaseline | None = None
) -> str:
    all_ids = {int(entry.id) for entry in entries}
    if baseline is not None:
        all_ids.update(int(pm_id) for pm_id in baseline.ids)
    highest = max(all_ids, default=0)
    if highest >= 999:
        raise ValueError("No three-digit postmortem IDs remain")
    return f"{highest + 1:03}"


def match_postmortems(
    entries: list[Postmortem], paths: list[str]
) -> list[tuple[Postmortem, list[str]]]:
    normalized_paths = [(path, normalize_repo_path(path)) for path in paths]
    matches: list[tuple[Postmortem, list[str]]] = []
    for entry in entries:
        hit_paths = sorted(
            {
                raw_path
                for raw_path, norm_path in normalized_paths
                if any(matcher.match(norm_path) for matcher in entry.matchers)
            }
        )
        if hit_paths:
            matches.append((entry, hit_paths))
    return matches


def changed_files_in_git(
    repo_root: Path, base: str, head: str | None = None
) -> list[str]:
    cmd = ["git", "diff", "--name-only", "--no-renames", "-z", base]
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
        "--base",
        help="Compare postmortem IDs against this Git revision to prevent deletions or reassignments",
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
    postmortem_dir = (args.dir or (repo_root / "docs" / "postmortem")).resolve()

    baseline = PostmortemBaseline()
    baseline_rev = args.base or (args.match_changed if args.dir is None else None)
    if baseline_rev is not None:
        try:
            rel_dir = postmortem_dir.relative_to(repo_root).as_posix()
        except ValueError:
            rel_dir = "docs/postmortem"
        baseline = read_baseline(repo_root, baseline_rev, rel_dir)

    entries, problems = inspect_postmortems(postmortem_dir, baseline)
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        return 1

    if args.next:
        print(next_postmortem_id(entries, baseline))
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
