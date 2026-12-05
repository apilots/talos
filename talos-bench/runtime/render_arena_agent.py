"""Pin the product YAML and shared runtime for a single-file Arena upload."""

import argparse
import ast
from hashlib import sha256
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
RUNTIME_DIR = "talos-bench/runtime"


def render(revision, provider=None):
    def git(*args):
        return subprocess.check_output(["git", "-C", str(ROOT), *args])

    revision = git("rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}").decode().strip()
    source = git("show", f"{revision}:{RUNTIME_DIR}/arena_agent.py").decode()
    if "CONFIG_SOURCE = None" not in source or "CONFIG_FILES = {}" not in source:
        raise ValueError("The selected commit does not include the catalog-based Arena adapter")
    runtime_files = next((ast.literal_eval(node.value) for node in ast.parse(source).body
                          if isinstance(node, ast.Assign)
                          and any(isinstance(target, ast.Name) and target.id == "RUNTIME_FILES"
                                  for target in node.targets)), None)
    if not isinstance(runtime_files, tuple):
        raise ValueError("The selected commit does not include the native-environment Arena adapter")
    paths = ("conf/talos-bench.yaml", *(f"{RUNTIME_DIR}/{name}" for name in runtime_files))
    hashes = {path: sha256(git("show", f"{revision}:{path}")).hexdigest() for path in paths}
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
