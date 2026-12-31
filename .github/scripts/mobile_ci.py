"""Check native app transport boundaries and select simulator jobs for this revision."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys

from pr_change_scope import changed_paths


PROJECTS = {
    "ios": "mobile/ios/Talos.xcodeproj/project.pbxproj",
    "android": "mobile/android/app/build.gradle.kts",
}
SHARED = ("sdk/", "mobile/shared/", "mobile/contracts/", "talos-rs/crates/gateway/",
          ".github/workflows/mobile.yml", ".github/scripts/mobile_ci")
# Keep file access, browser launches and typed SDK calls available in the UI.
RAW_TRANSPORT = re.compile(
    r'\b(?:URLSession\w*|URLRequest|NSURLConnection|NWConnection|Alamofire|'
    r'OkHttpClient|okhttp3|retrofit2|HttpClient|Https?URLConnection|GatewayTransport|'
    r'GatewayHttpExecutor|JSONRPCTransport)\b|'
    r'\.\s*(?:openConnection|openStream|rpc)\s*\(|'
    r'"(?:https?://[^"/]+)?/(?:v1|rpc|gateway|api)(?:/|\?|")'
)


def production_source(path):
    if path.suffix == ".swift":
        return not {"Tests", "TalosTests", "TalosUITests"}.intersection(path.parts)
    if path.suffix not in (".kt", ".java") or "src" not in path.parts:
        return False
    source_set = path.parts[path.parts.index("src") + 1]
    return not source_set.startswith(("test", "androidTest"))


def violations(paths):
    inventory = Path(__file__).resolve().parents[2] / "sdk/contracts/inventory.json"
    methods = {op["id"] for op in json.loads(inventory.read_text())["operations"] if op["kind"] == "rpc" and "/" in op["id"]}
    for path in paths:
        if not production_source(path):
            continue
        for number, line in enumerate(path.read_text().splitlines(), 1):
            line = re.sub(r"/\*.*?\*/", "", line)
            if line.lstrip().startswith(("//", "/*", "*")):
                continue
            if RAW_TRANSPORT.search(line) or methods.intersection(re.findall(r'"([\w/]+)"', line)):
                yield f"{path}:{number}: use the typed SDK for Gateway and network access"


def select(paths, changes):
    for platform, project in PROJECTS.items():
        prefix = f"mobile/{platform}/"
        if project not in paths:
            if any(path.startswith(prefix) and production_source(Path(path)) for path in paths):
                raise SystemExit(f"Mobile sources exist without {project}")
            print(f"Skipping {platform}: no app in this checkout")
            continue
        if changes is None or any(path.startswith((*SHARED, prefix)) for path in changes):
            yield platform
        else:
            print(f"Skipping {platform}: no app or SDK changes")


if __name__ == "__main__":
    files = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "mobile"], text=True
    )
    paths = {path for path in files.split("\0") if path and Path(path).is_file()}
    problems = list(violations(map(Path, sorted(paths))))
    if problems:
        sys.exit("\n".join(problems))
    base = os.getenv("BASE_SHA")
    changes = changed_paths(base, "HEAD") if base and base != "0" * 40 else None
    with open(os.getenv("GITHUB_OUTPUT", os.devnull), "a") as output:
        for platform in select(paths, changes):
            print(f"Selected {platform}")
            print(f"{platform}=true", file=output)
