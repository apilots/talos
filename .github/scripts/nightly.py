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
STABLE = re.compile(rf"v({BASE})(?:-[1-9][0-9]*)?")
NIGHTLY = re.compile(BASE + r"-nightly\.[0-9]{8}")
SUFFIXES = ["macos-arm64.dmg"] + [
    f"linux-{arch}.{ext}" for arch in ("amd64", "arm64") for ext in ("AppImage", "deb")
]


def version_key(tag):
    base, date = tag.split("-nightly.")
    return (*map(int, base.split(".")), int(date))


def github(path, *args):
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"
    return subprocess.check_output(["gh", "api", endpoint, *args], text=True)


def run_date(sha):
    # created_at is immutable across attempts, unlike run_started_at.
    run = json.loads(github(f"actions/runs/{os.environ['GITHUB_RUN_ID']}"))
    if run["head_sha"] != sha:
        raise SystemExit("Nightly source does not match the original workflow run")
    created = datetime.fromisoformat(run["created_at"].replace("Z", "+00:00"))
    return created.astimezone(ZoneInfo("Asia/Shanghai")).strftime("%Y%m%d")


def plan(snapshot, date, sha, published):
    if re.fullmatch(BASE, snapshot):
        return None  # Stable release preparation.
    if not re.fullmatch(BASE + "-SNAPSHOT", snapshot):
        raise ValueError("Expected a main development snapshot")
    version = snapshot.removesuffix("-SNAPSHOT") + "-nightly." + date
    candidate = version_key(version)
    latest = None
    for release in published:
        tag = release["tag_name"]
        if release["draft"]:
            continue
        if not release["prerelease"]:
            stable = STABLE.fullmatch(tag)
            if stable and tuple(map(int, stable[1].split("."))) >= candidate[:3]:
                return None
            continue
        if not NIGHTLY.fullmatch(tag):
            continue
        if version_key(tag) >= candidate or release["target_commitish"] == sha:
            return None
        if latest is None or version_key(tag) > version_key(latest):
            latest = tag
    if latest:
        # Compare against the actual published tag, even if main has moved on.
        status = github(f"compare/{latest}...{sha}?per_page=1", "--jq", ".status").strip()
        if status != "ahead":
            return None
    return version


def releases():
    rows = github("releases?per_page=100", "--paginate", "--jq",
                  ".[] | {tag_name, target_commitish, prerelease, draft} | @json")
    return [json.loads(line) for line in rows.splitlines()]


def nightly_tags(published):
    tags = (r["tag_name"] for r in published if not r["draft"] and r["prerelease"]
            and NIGHTLY.fullmatch(r["tag_name"]))
    return sorted(tags, key=version_key, reverse=True)


def cleanup(published):
    for tag in nightly_tags(published)[10:]:
        subprocess.run(["gh", "release", "delete", tag, "--cleanup-tag", "--yes"], check=True)


def release_notes(published, sha):
    repo = "https://github.com/" + os.environ["GITHUB_REPOSITORY"]
    lines = [f"Experimental Desktop build from main at [`{sha[:9]}`]({repo}/commit/{sha})."]
    tags = nightly_tags(published)
    if not tags:
        return "\n".join(lines + ["", "First Desktop Nightly."])

    previous = tags[0]
    pages = github(f"compare/{previous}...{sha}?per_page=100", "--paginate", "--jq",
                   "{base: .base_commit.sha, commits: [.commits[] | "
                   "{sha, subject: (.commit.message | split(\"\\n\")[0])}]} | @json")
    groups = {"Features": [], "Bug Fixes": [], "Improvements": []}
    base = None
    for page in pages.splitlines():
        data = json.loads(page)
        base = data["base"]
        for commit in data["commits"]:
            subject = commit["subject"]
            if subject.startswith("Merge pull request "):
                continue  # The comparison already includes the merged commits.
            link = f"[`{commit['sha'][:9]}`]({repo}/commit/{commit['sha']})"
            pr = re.search(r"\s+\(#([0-9]+)\)$", subject)
            if pr:
                link = f"[#{pr[1]}]({repo}/pull/{pr[1]})"
                subject = subject[:pr.start()]
            kind = re.match(r"([a-z]+)(?:\([^)]+\))?!?:\s*", subject)
            section = {"feat": "Features", "fix": "Bug Fixes"}.get(
                kind[1] if kind else None, "Improvements")
            title = re.sub(r"([\\`*_\[\]<>])", r"\\\1", subject)
            groups[section].append(f"- {title} ({link})")
    if not base:
        raise ValueError("Missing Nightly comparison base")
    # SHA links survive removal of the older release and its tag.
    footer = f"[Full changelog since {previous}]({repo}/compare/{base}...{sha})"
    # Reserve space for the comparison and add only complete entries.
    remaining = 59000
    for section, entries in groups.items():
        for index, entry in enumerate(entries):
            remaining -= len(entry.encode()) + 1
            if remaining < 0:
                return "\n".join(lines + ["", "More changes are available in the full changelog.", "", footer])
            if index == 0:
                lines.extend(["", f"## {section}", ""])
            lines.append(entry)
    return "\n".join(lines + ["", footer])


def eligible_version(snapshot, candidate=None, published=None):
    sha = os.environ["GITHUB_SHA"]
    date = run_date(sha)
    version = plan(snapshot, date, sha, releases() if published is None else published)
    if candidate is not None and candidate != version:
        raise SystemExit("Nightly already published, superseded or inconsistent with the original plan")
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
        published = releases()
        eligible_version(snapshot, sys.argv[2], published)
        Path("nightly-notes.md").write_text(release_notes(published, os.environ["GITHUB_SHA"]) + "\n")
    elif sys.argv[1] == "cleanup":
        cleanup(releases())
    elif sys.argv[1] == "stamp":
        stamp(snapshot, sys.argv[2])
    elif sys.argv[1] == "manifest":
        manifest(Path("assets"), sys.argv[2], os.environ["GITHUB_SHA"])
    else:
        raise SystemExit("Expected verify-publish, cleanup, plan, stamp or manifest")
