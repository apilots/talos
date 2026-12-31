"""Check the SwiftPM dependency graph and imports, including platform-only sources."""

import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ALLOWED = {
    "SessionStorage": {"TalosModels"},
    "TalosUI": set(),
    "WorkspaceFeature": {"TalosModels", "TalosUI"},
    "AgentsFeature": {"TalosModels", "TalosUI", "AvatarAssets"},
    "AutomationFeature": {"TalosModels", "TalosUI"},
    "AccountFeature": {"TalosModels", "TalosUI"},
    "ProjectsFeature": {"TalosModels", "TalosUI"},
    "ExecutionFeature": {"TalosModels", "TalosUI", "MarkdownUI"},
    "ApprovalsFeature": {"TalosModels", "TalosUI"},
    "SubagentsFeature": {"TalosModels", "TalosUI"},
    "SessionsFeature": {
        "TalosModels", "TalosUI", "WorkspaceFeature", "AgentsFeature", "SessionStorage", "ProjectsFeature",
        "ExecutionFeature", "ApprovalsFeature", "AutomationFeature", "SubagentsFeature",
    },
}
IMPORT = re.compile(
    r"^\s*(?:(?:public|internal|package|private|fileprivate|@\w+)\s+)*import\s+"
    r"(?:(?:typealias|struct|class|enum|protocol|let|var|func)\s+)?(\w+)",
    re.M,
)


def violations(manifest):
    # The Xcode composition root injects scoped clients. Gateway wire calls belong in the SDK.
    for source in (ROOT / "Talos").rglob("*.swift"):
        text = source.read_text(encoding="utf-8")
        if "TalosWire" in IMPORT.findall(text) or re.search(r"\b(?:GatewayAPI|Wire)\b|\.api\b", text):
            yield f"{source.relative_to(ROOT)} must use SDK services for Gateway operations"
    targets = {t["name"]: t for t in manifest["targets"] if t["type"] != "test"}
    for name in sorted(set(targets) ^ set(ALLOWED)):
        yield f"Review module boundary for {name}"
    for name, target in targets.items():
        dependencies = {next(iter(d.values()))[0] for d in target["dependencies"]}
        for dependency in sorted(dependencies - ALLOWED.get(name, set())):
            yield f"Disallowed dependency {name} -> {dependency}"
        path = ROOT / target.get("path", f"Sources/{name}")
        for source in path.rglob("*.swift"):
            imports = set(IMPORT.findall(source.read_text(encoding="utf-8")))
            forbidden = (imports & (set(targets) | {"TalosModels", "TalosSDK", "TalosWire"})) - dependencies
            if name == "SessionStorage":
                forbidden |= imports & {"UIKit", "SwiftUI", "AppKit"}
            if name.endswith("Feature") or name == "TalosUI":
                forbidden |= imports & {"Security", "CryptoKit", "Network"}
            for module in sorted(forbidden):
                yield f"{source.relative_to(ROOT)} cannot import {module}"


if __name__ == "__main__":
    package = json.loads(subprocess.check_output(["swift", "package", "dump-package"], cwd=ROOT))
    problems = list(violations(package))
    if problems:
        sys.exit("\n".join(problems))
    print(f"Verified boundaries of {len(ALLOWED)} production modules")
