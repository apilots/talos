"""Pin the product YAML and shared runtime for a single-file Arena upload."""

import argparse
from hashlib import sha256
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
CONFIG_FILES = (
    "conf/talos-dev.yaml",
    "talos-bench/runtime/run_talos.py",
    "talos-bench/runtime/atif.py",
    "talos-bench/runtime/delegation_watch.py",
    "talos-bench/runtime/payload.py",
)


def render(revision, provider=None):
    def git(*args):
        return subprocess.check_output(["git", "-C", str(ROOT), *args])

    revision = git("rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}").decode().strip()
    hashes = {path: sha256(git("show", f"{revision}:{path}")).hexdigest() for path in CONFIG_FILES}
    source = git("show", f"{revision}:talos-bench/runtime/arena_agent.py").decode()
    if "CONFIG_SOURCE = None" not in source or "CONFIG_FILES = {}" not in source:
        raise ValueError("The selected commit does not include the catalog-based Arena adapter")
    source = source.replace("CONFIG_SOURCE = None", f"CONFIG_SOURCE = {revision!r}", 1)
    source = source.replace("CONFIG_FILES = {}", f"CONFIG_FILES = {hashes!r}", 1)
    if provider:
        source = source.replace('DEFAULT_PROVIDER = "deepseek"', f"DEFAULT_PROVIDER = {provider!r}", 1)
    return source


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", default="HEAD", help="Published Talos commit containing the adapter and catalog")
    parser.add_argument("--provider", choices=("deepseek", "baseten"))
    options = parser.parse_args()
    print(render(options.revision, options.provider), end="")
