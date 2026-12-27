#!/usr/bin/env python3
"""Check Rust source edges invisible to Cargo, including accesses via local bindings."""

import re
from pathlib import Path


WORKSPACE = Path(__file__).resolve().parents[1] / "talos-rs"
SERVICE = Path("crates/orchestration/service/src")
HARNESS = Path("crates/agent/harness/src")
STORE = Path("crates/orchestration/store/src")
HOST = Path("crates/app/talos-base/src")
RELAY_HOST = HOST / "relay_host.rs"
TRANSPORTS = (
    Path("crates/gateway/http/src"),
    Path("crates/gateway/app-server/src"),
    Path("apps/sdk-embedded/src"),
)
# Consume literals before inspecting comments, braces or separators. Do not
# mistake Rust lifetimes for char literals. Block comments may be nested.
TOKEN = re.compile(
    r'//[^\n]*|/\*|\*/|(?:br|cr|r)(?P<hashes>\#*)".*?"(?P=hashes)'
    r'|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\\n])\'|\w+|::|[^\s]',
    re.DOTALL,
)
TEST_CFG = re.compile(
    r'#\[cfg\((?:test|feature="test-support"|any\((?:test|feature="test-support")(?:,(?:test|feature="test-support"))*,?\))\)\]'
)
RULES = {
    "store": (
        # A Store can return an async result. It must not run caller-provided
        # native preparation or another business callback during a Fork.
        (r'\bfn\s+\w*fork\w*\b(?:(?:(?!\)\s*->)[^{;])*?|[^{;]*?\bwhere\b[^{;]*?)\b'
         r'(?:Future|IntoFuture|BoxFuture|LocalBoxFuture|Fn|FnOnce|FnMut|AsyncFn|AsyncFnOnce|AsyncFnMut)\b',
         "Service owns Fork preparation and business callbacks"),
    ),
    "desktop_host": (
        (r'\.\s*browser\s*\(\s*\)\s*\.\s*operate\s*\(',
         "route Desktop browser operations through Gateway"),
        (r'\b(?:self|runtime)\s*\.\s*service\s*\.\s*account\b',
         "route Desktop account operations through Gateway"),
    ),
    "relay_host": (
        (r'\bRelayToHost\s*::\s*(?:RequestHead|MediaOpen)\b|\bfn\s+desktop_media_handler\b',
         "Gateway HTTP owns Relay request and media dispatch"),
        (r'\brouter\s*\.\s*oneshot\s*\(', "dispatch relayed HTTP through Gateway HTTP"),
    ),
    "domain": (
        (r'\btalos_harness\s*::\s*(?:\{[^};]*?\b)?(?:queue|subagent|session_gate|Execution|ExecutionCore)\b',
         "use TurnService operations for execution"),
        (r'\bturns\s*::\s*(?:\{[^};]*?\b)?(?:invocation|queue)\b', "private Turns module"),
    ),
    "timeline_storage": (
        (r'\b(?:NodeEnvironment|EnvironmentContext|environment_context|ensure_local_environment_available)\b'
         r'|\b(?:\w+_)?environment\s*\(',
         "Timeline reads execution data directly from Store"),
    ),
    "timeline": (
        (r'\b(?:crate|super(?:\s*::\s*super)*)\s*::\s*(?:\{[^};]*?\b)?automation\b',
         "Timeline consumes Store projections and change events, not Automation internals"),
    ),
    "turns": (
        (r'\b(?:session_)?automation\b(?:\s*(?:\(\s*\)|\?|\.\s*(?:as_ref|upgrade)))*\s*\.\s*store\b',
         "use Automation operations instead of its store"),
        (r'\btalos_store\s*::\s*(?:\{[^};]*?\b)?automation\b', "Automation owns its Store"),
    ),
    "transport": (
        (r'\b(?:talos_service|talos_store|agent_protocol|talos_agent|talos_harness|sqlx)\s*::',
         "use Gateway contracts"),
        (r'\b(?:state|runtime|self)\s*\.\s*(?:app|service|event_service)\s*\.', "enter through Gateway"),
        (r'\.\s*(?:publish_committed|publish_active_turn|publish_automation_changed|publish_message_queue_changed)\s*\(',
         "only Service may publish product changes"),
    ),
}


def tokens(source):
    pos = 0
    while True:
        match = TOKEN.search(source, pos)
        if not match:
            return
        pos = match.end()
        value = match.group()
        if value == "/*":
            depth = 1
            for delimiter in re.finditer(r"/\*|\*/", source[pos:]):
                depth += 1 if delimiter.group() == "/*" else -1
                if not depth:
                    pos += delimiter.end()
                    break
            else:
                raise ValueError("unterminated block comment")
        elif not value.startswith("//"):
            yield value, match.start()


def production_source(source):
    """Retain line positions while skipping test-only items, fields and expressions."""
    items = list(tokens(source))
    out = ["\n" if char == "\n" else " " for char in source]
    i = 0
    while i < len(items):
        value, start = items[i]
        i += 1
        if value == "#" and i < len(items) and items[i][0] == "[":
            end = i
            while end < len(items) and items[end][0] != "]":
                end += 1
            attr = "".join(t for t, _ in items[i-1:end+1])
            if TEST_CFG.fullmatch(attr):
                i = end + 1
                depth = 0
                while i < len(items):
                    token = items[i][0]
                    i += 1
                    if token in ("{", "(", "["):
                        depth += 1
                    elif token in ("}", ")", "]"):
                        depth -= 1
                    if depth == 0 and token in ("}", ";", ","):
                        break
                    if depth < 0:
                        i -= 1
                        break
                continue
        if '"' not in value and not value.startswith("'"):
            out[start:start+len(value)] = value
    return "".join(out)


def violations(source, layer):
    code = production_source(source)
    if layer in ("domain", "timeline", "timeline_access"):
        # Compiler visibility handles other aliases. Queue response fields and
        # similarly named methods on unrelated objects must remain legal.
        access = r"\bturns\b(?:\s*\(\s*\))?"
        bindings = re.finditer(
            r"\blet\s+(?:mut\s+)?(\w+)\s*=\s*&?\s*(?:\w+\s*\.\s*)*" + access
            + r"(?:\s*\.\s*(?:clone|as_ref)\s*\(\s*\))?\s*;", code,
        )
        field = r"\s*\.\s*(?:core|queue|execution)\b"
        for match in re.finditer(access + field, code):
            yield code.count("\n", 0, match.start()) + 1, "use Turns operations instead of private fields"
        for binding in bindings:
            name = re.escape(binding.group(1))
            # Do not follow bindings across a new item or explicit shadowing.
            remaining = code[binding.end():]
            body = re.split(r"\b(?:fn\s+\w+|let\s+(?:mut\s+)?" + name + r")\b", remaining, maxsplit=1)[0]
            for match in re.finditer(r"(?<![.\w])" + name + field, body):
                yield code.count("\n", 0, binding.end()+match.start()) + 1, "private Turns binding"
    if layer in ("timeline", "timeline_access"):
        rules = RULES["domain"] + RULES["timeline_storage"]
        if layer == "timeline":
            rules += RULES["timeline"]
    else:
        rules = RULES[layer]
    for pattern, message in rules:
        for match in re.finditer(pattern, code):
            yield code.count("\n", 0, match.start()) + 1, message


def main():
    errors = []
    root = WORKSPACE / RELAY_HOST
    desktop = [WORKSPACE / HOST / name for name in ("desktop_application.rs", "desktop_enrollment.rs")]
    for adapter in (*desktop, root, *sorted(root.with_suffix("").rglob("*.rs"))):
        if adapter.stem == "tests" or adapter.stem.endswith("_tests"):
            continue
        source = adapter.read_text(encoding="utf8")
        for layer in ("transport", "desktop_host" if adapter in desktop else "relay_host"):
            for line, message in violations(source, layer):
                errors.append(f"{adapter.relative_to(WORKSPACE)}:{line}: {message}")
    for directory in (SERVICE, HARNESS, STORE, *TRANSPORTS):
        root = WORKSPACE / directory
        if not root.is_dir():
            raise SystemExit(f"Missing Rust source root: {root}")
        for path in sorted(root.rglob("*.rs")):
            relative = path.relative_to(root)
            if ({"test_support", "tests"} & set(relative.parts)
                    or path.stem == "tests" or path.stem.endswith("_tests")):
                continue
            layer = "store" if directory == STORE else "transport"
            if directory == HARNESS:
                layer = "turns"
            elif directory == SERVICE:
                layer = "turns" if relative.parts[0] == "turns" else "domain"
                # TalosService authorizes and wires the subscription in access.rs.
                if relative.parts[0] == "timeline":
                    layer = "timeline_access" if relative.parts == ("timeline", "access.rs") else "timeline"
            for line, message in violations(path.read_text(encoding="utf8"), layer):
                errors.append(f"{path.relative_to(WORKSPACE)}:{line}: {message}")
    if errors:
        raise SystemExit("\n".join(errors))
    print("PASS Service, Harness, Store and transport source boundaries")


if __name__ == "__main__":
    main()
