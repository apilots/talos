"""Plan and package Desktop previews without changing the source branch."""

import hashlib
import json
import os
import re
import subprocess
import sys
from datetime import datetime
from pathlib import Path
from zoneinfo import ZoneInfo

BASE = r"[0-9]+\.[0-9]+\.[0-9]+"
NIGHTLY = re.compile(BASE + r"-nightly\.[0-9]{8}")
SUFFIXES = ["macos-arm64.dmg"] + [
    f"linux-{arch}.{ext}" for arch in ("amd64", "arm64") for ext in ("AppImage", "deb")
]


def verify_source():
    # A rerun keeps the original SHA even if a newer Nightly has already shipped.
    if os.environ["GITHUB_RUN_ATTEMPT"] == "1":
        return
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/git/ref/heads/main"
    head = subprocess.check_output(["gh", "api", endpoint, "--jq", ".object.sha"], text=True)
    if head.strip() != os.environ["GITHUB_SHA"]:
        raise SystemExit("Cannot rerun a Nightly after main has advanced")


def plan(snapshot, date, sha, published):
    if re.fullmatch(BASE, snapshot):
        return None  # Stable release preparation.
    if not re.fullmatch(BASE + "-SNAPSHOT", snapshot):
        raise ValueError("Expected a main development snapshot")
    version = snapshot.removesuffix("-SNAPSHOT") + "-nightly." + date
    for release in published:
        tag = release["tag_name"]
        if release["draft"] or not release["prerelease"] or not NIGHTLY.fullmatch(tag):
            continue
        if tag == version or release["target_commitish"] == sha:
            return None
    return version


def eligible_version(snapshot, candidate=None):
    verify_source()
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/releases?per_page=100"
    releases = subprocess.check_output([
        "gh", "api", "--paginate", endpoint,
        "--jq", ".[] | {tag_name, target_commitish, prerelease, draft} | @json",
    ], text=True)
    date = datetime.now(ZoneInfo("Asia/Shanghai")).strftime("%Y%m%d")
    version = plan(snapshot, date, os.environ["GITHUB_SHA"],
                   (json.loads(line) for line in releases.splitlines()))
    # Rerunning only failed jobs may reuse a previous day's successful plan.
    if candidate is not None and candidate != version:
        raise SystemExit("Nightly already published or build plan expired")
    return version


def stamp(snapshot, version):
    if not NIGHTLY.fullmatch(version) or version.split("-")[0] + "-SNAPSHOT" != snapshot:
        raise ValueError("Nightly must match the source snapshot")
    files = subprocess.check_output(["bash", "scripts/check-release-version.sh", "--files"], text=True)
    for name in files.splitlines():
        if name.startswith("deploy/"):
            continue
        path = Path(name)
        content = path.read_text()
        if snapshot not in content:
            raise ValueError(f"Missing snapshot in {name}")
        path.write_text(content.replace(snapshot, version))


def manifest(directory, version, sha):
    if not NIGHTLY.fullmatch(version):
        raise ValueError("Invalid Nightly version")
    assets = []
    for suffix in SUFFIXES:
        path = directory / f"Talos-Desktop-{version}-{suffix}"
        size = path.stat().st_size
        if not 0 < size <= 1024**3:
            raise ValueError(f"Invalid size for {path}")
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        assets.append(dict(name=path.name, size=size, sha256=digest))
    data = dict(version=version, tag=version, source_sha=sha, assets=assets)
    (directory / "manifest.json").write_text(json.dumps(data, indent=2) + "\n")


if __name__ == "__main__":
    snapshot = json.loads(Path("talos-app/desktop/package.json").read_text())["version"]
    if sys.argv[1] == "plan":
        print(f"version={eligible_version(snapshot) or ''}")
    elif sys.argv[1] == "verify-publish":
        eligible_version(snapshot, sys.argv[2])
    elif sys.argv[1] == "stamp":
        stamp(snapshot, sys.argv[2])
    elif sys.argv[1] == "manifest":
        manifest(Path("assets"), sys.argv[2], os.environ["GITHUB_SHA"])
    else:
        raise SystemExit("Expected verify-publish, plan, stamp or manifest")
