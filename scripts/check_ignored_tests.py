#!/usr/bin/env python3
"""Require every ignored test to link a tracking GitHub issue.

Rust #[ignore] / #[ignore = "..."] / cfg_attr(..., ignore ...) must put an
apilots/talos issue URL in the attribute reason:

    #[ignore = "https://github.com/apilots/talos/issues/N reason"]

Unconditional frontend skips (it.skip / test.skip / describe.skip / xit /
xtest / xdescribe) must include the same URL in the skip string or in a
nearby comment. Conditional gates such as `const x = cond ? describe :
describe.skip` and Vitest `skipIf` are out of scope.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ISSUE_URL_RE = re.compile(r"https://github\.com/apilots/talos/issues/[0-9]+")
RUST_SKIP_DIRS = {".git", "target"}
FRONTEND_SKIP_DIRS = {
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    ".next",
    "generated",
}
FRONTEND_SUFFIXES = {".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"}
FRONTEND_SKIP_CALL_RE = re.compile(
    r"(?<![\w.$])(?:(?:describe|it|test)\.skip|xdescribe|xit|xtest)"
    r"(?:\.\w+)*\s*\("
)
CFG_ATTR_IGNORE_RE = re.compile(r"(?:^|,)\s*ignore\b")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="check_ignored_tests.py",
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root to scan (default: the checkout that contains this script)",
    )
    return parser.parse_args(argv)


def is_ident_char(char: str) -> bool:
    return char.isalnum() or char == "_"


def starts_string(text: str, i: int) -> int | None:
    """If a Rust string literal starts at i, return the index of its opening quote."""
    if i < len(text) and text[i] == '"':
        return i
    if i > 0 and is_ident_char(text[i - 1]):
        return None
    prefixes = ("br", "rb", "b", "r")
    rest = text[i:]
    for prefix in prefixes:
        if not rest.startswith(prefix):
            continue
        j = i + len(prefix)
        while j < len(text) and text[j] == "#":
            j += 1
        if j < len(text) and text[j] == '"':
            return j
    return None


def end_of_string(text: str, quote_at: int) -> int:
    """Return the index just after the string whose opening quote is quote_at."""
    hashes = 0
    k = quote_at - 1
    while k >= 0 and text[k] == "#":
        hashes += 1
        k -= 1
    if hashes:
        end = '"' + "#" * hashes
        found = text.find(end, quote_at + 1)
        return len(text) if found < 0 else found + len(end)
    i = quote_at + 1
    while i < len(text):
        char = text[i]
        if char == "\\":
            i += 2
            continue
        if char == '"':
            return i + 1
        i += 1
    return i


def rust_attributes(text: str) -> list[tuple[int, str]]:
    """Return (line_number, attribute body) for #[...] attributes in code."""
    found: list[tuple[int, str]] = []
    i = 0
    length = len(text)
    while i < length:
        char = text[i]
        nxt = text[i + 1] if i + 1 < length else ""
        quote_at = starts_string(text, i)
        if quote_at is not None:
            i = end_of_string(text, quote_at)
            continue
        if char == "/" and nxt == "/":
            newline = text.find("\n", i)
            i = length if newline < 0 else newline + 1
            continue
        if char == "/" and nxt == "*":
            end = text.find("*/", i + 2)
            i = length if end < 0 else end + 2
            continue
        if char == "#" and nxt == "[":
            line = text.count("\n", 0, i) + 1
            i += 2
            depth = 1
            body_start = i
            while i < length and depth:
                quote_at = starts_string(text, i)
                if quote_at is not None:
                    i = end_of_string(text, quote_at)
                    continue
                if text[i] == "/" and i + 1 < length and text[i + 1] == "/":
                    newline = text.find("\n", i)
                    i = length if newline < 0 else newline + 1
                    continue
                if text[i] == "/" and i + 1 < length and text[i + 1] == "*":
                    end = text.find("*/", i + 2)
                    i = length if end < 0 else end + 2
                    continue
                if text[i] == "[":
                    depth += 1
                elif text[i] == "]":
                    depth -= 1
                    if depth == 0:
                        found.append((line, text[body_start:i].strip()))
                        i += 1
                        break
                i += 1
            continue
        i += 1
    return found


def strings_blanked(text: str) -> str:
    chars = list(text)
    i = 0
    while i < len(text):
        quote_at = starts_string(text, i)
        if quote_at is not None:
            after = end_of_string(text, quote_at)
            for j in range(quote_at, after):
                if chars[j] != "\n":
                    chars[j] = " "
            i = after
            continue
        i += 1
    return "".join(chars)


def is_ignore_attribute(body: str) -> bool:
    stripped = body.strip()
    if stripped.startswith("ignore") and (
        len(stripped) == 6 or not is_ident_char(stripped[6])
    ):
        return True
    if not stripped.startswith("cfg_attr"):
        return False
    return bool(CFG_ATTR_IGNORE_RE.search(strings_blanked(stripped)))


def compact(text: str, limit: int = 160) -> str:
    display = re.sub(r"\s+", " ", text).strip()
    if len(display) > limit:
        return display[: limit - 3] + "..."
    return display


def rust_violations(path: Path, text: str) -> list[str]:
    errors = []
    for line, body in rust_attributes(text):
        if not is_ignore_attribute(body):
            continue
        if ISSUE_URL_RE.search(body):
            continue
        errors.append(
            f"{path.as_posix()}:{line}: #[ignore] must link a GitHub issue "
            f'of the form https://github.com/apilots/talos/issues/N ...\n'
            f"  #[{compact(body)}]"
        )
    return errors


def frontend_skip_violations(path: Path, text: str) -> list[str]:
    errors = []
    lines = text.splitlines()
    for index, line in enumerate(lines):
        code_only = line[: line.find("//")] if "//" in line else line
        if not FRONTEND_SKIP_CALL_RE.search(code_only):
            continue
        window = "\n".join(lines[max(0, index - 3) : index + 1])
        if ISSUE_URL_RE.search(window):
            continue
        errors.append(
            f"{path.as_posix()}:{index + 1}: frontend skip must link a GitHub "
            f"issue of the form https://github.com/apilots/talos/issues/N in "
            f"the skip string or a nearby comment\n"
            f"  {compact(line)}"
        )
    return errors


def iter_files(root: Path, skip_dirs: set[str], suffixes: set[str]):
    for path in sorted(root.rglob("*")):
        if not path.is_file() or path.suffix not in suffixes:
            continue
        if any(part in skip_dirs for part in path.parts):
            continue
        yield path


def count_frontend_skips(text: str) -> int:
    count = 0
    for line in text.splitlines():
        code_only = line[: line.find("//")] if "//" in line else line
        if FRONTEND_SKIP_CALL_RE.search(code_only):
            count += 1
    return count


def collect_violations(root: Path) -> tuple[list[str], int, int]:
    errors: list[str] = []
    rust_count = 0
    frontend_count = 0
    for path in iter_files(root, RUST_SKIP_DIRS, {".rs"}):
        text = path.read_text(encoding="utf-8")
        rel = path.relative_to(root)
        rust_count += sum(
            1 for _line, body in rust_attributes(text) if is_ignore_attribute(body)
        )
        errors.extend(rust_violations(rel, text))
    for path in iter_files(root, FRONTEND_SKIP_DIRS, FRONTEND_SUFFIXES):
        text = path.read_text(encoding="utf-8")
        rel = path.relative_to(root)
        frontend_count += count_frontend_skips(text)
        errors.extend(frontend_skip_violations(rel, text))
    return errors, rust_count, frontend_count


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    root = args.root.resolve()
    if not root.is_dir():
        print(f"Root does not exist or is not a directory: {root}", file=sys.stderr)
        return 2
    errors, rust_count, frontend_count = collect_violations(root)
    if errors:
        print("\n".join(errors), file=sys.stderr)
        print(
            f"Ignored-test issue check failed: {len(errors)} missing issue link(s).",
            file=sys.stderr,
        )
        return 1
    print(
        "Ignored-test issue check passed: "
        f"{rust_count} Rust #[ignore], {frontend_count} frontend skip(s)."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
