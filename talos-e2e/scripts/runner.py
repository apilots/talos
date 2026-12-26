"""Filesystem scenario selection and read-only prerequisites for the shell runner."""
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

NUMBERED = re.compile(r"^[0-9]{2}_.+")
FIELDS = {"commands", "python_modules", "checks", "platforms", "env", "live_env", "binaries"}
MODEL_MODES = {"mock", "live_only", "incomplete"}
RUNTIME_MODEL_MODES = {"mock", "live"}
CHECKS = {"docker", "cloud", "multi_computer_auth", "model", "chrome", "display", "caddy", "connections_image", "server_image", "sandbox", "standalone_docker"}


def resolve_model_mode(mode=None):
    selected = (os.environ.get("TALOS_E2E_MODEL_MODE") if mode is None else mode) or "mock"
    if selected not in RUNTIME_MODEL_MODES:
        raise ValueError(f"Unknown model mode: {selected} (expected mock or live)")
    return selected


def case_model_classification(req):
    if "model" not in req.get("checks", []):
        return "free"
    return req.get("model_mode", "incomplete")


def case_execution_type(req, model_mode=None):
    mode = resolve_model_mode(model_mode)
    classification = case_model_classification(req)
    if classification == "free":
        return "fixture-only" if "mockllm" in req.get("binaries", []) else "no-model"
    if mode == "live":
        return "live"
    return "mock" if classification == "mock" else "no-model"


def discover(root):
    cases = []
    for entry in root.iterdir():
        if not NUMBERED.fullmatch(entry.name):
            continue
        candidates = entry.glob("*.sh") if entry.is_dir() else [entry]
        for path in candidates:
            if path.suffix != ".sh" or not path.is_file():
                continue
            if entry.is_symlink() or path.is_symlink():
                raise ValueError(f"Scenario symlinks are not allowed: {path}")
            cases.append(path.relative_to(root).as_posix())
    return sorted(cases)


def select(root, group="", case=""):
    catalog = discover(root)
    if group:
        selected = [name for name in catalog if Path(name).parent.as_posix() == group]
    elif case:
        name = case.removesuffix(".sh")
        selected = [path for path in catalog if path.removesuffix(".sh") == name]
        if not selected and "/" not in name:
            selected = [path for path in catalog if Path(path).stem == name]
        if len(selected) > 1:
            raise ValueError(f"Ambiguous scenario case: {case}\n" + "\n".join(selected))
    else:
        selected = catalog
    if not selected:
        raise ValueError(f"No scenarios found for {group or case or root}")
    return selected


def requirements(root, case, *, model_mode=None):
    folder = (root / case).parent
    path = folder / "requirements.json"
    if not path.is_file():
        raise ValueError(f"Missing dependency declaration: {path}")
    document = json.loads(path.read_text())
    if not isinstance(document, dict) or set(document) - {"default", "cases"}:
        raise ValueError(f"Unknown declaration fields: {path}")
    overrides = document.get("cases", {})
    if not isinstance(document.get("default", {}), dict) or not isinstance(overrides, dict):
        raise ValueError(f"Invalid dependency declaration: {path}")
    for name in overrides:
        if Path(name).name != name or not (folder / name).is_file():
            raise ValueError(f"Unknown case override {name}: {path}")
    result = {**document.get("default", {}), **overrides.get(Path(case).name, {})}
    if set(result) - (FIELDS | {"model_mode"}):
        raise ValueError(f"Invalid dependency declaration: {path}")
    if "model_mode" in result and result["model_mode"] not in MODEL_MODES:
        raise ValueError(f"Invalid model_mode in dependency declaration: {path}")
    if any(not isinstance(v, list) or any(not isinstance(item, str) for item in v)
           for k, v in result.items() if k != "model_mode"):
        raise ValueError(f"Invalid dependency declaration: {path}")
    if set(result.get("checks", [])) - CHECKS or set(result.get("binaries", [])) - {"server", "cli", "connections", "app_server", "test_client", "mockllm", "sandbox"}:
        raise ValueError(f"Unknown dependency or binary: {path}")
    mode = resolve_model_mode(model_mode)
    if mode == "live" and result.get("live_env"):
        result["env"] = list(dict.fromkeys([*result.get("env", []), *result["live_env"]]))
    if case_model_classification(result) == "mock":
        binaries = list(result.get("binaries", []))
        if mode == "mock":
            if "mockllm" not in binaries:
                binaries.append("mockllm")
        else:
            binaries = [b for b in binaries if b != "mockllm"]
        result["binaries"] = binaries
    return result


def probe(argv):
    try:
        return subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                              timeout=15, check=False).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def executable(name):
    return bool(shutil.which(name))


def check_dependency(kind, value, root, model_mode="mock"):
    if kind == "commands":
        return None if executable(value) else f"install executable {value}"
    if kind == "python_modules":
        return None if probe([sys.executable, "-c", "import " + value]) else f"install Python module {value} for {sys.executable}"
    if kind == "env":
        return None if os.environ.get(value) else f"set {value} (value is never printed)"
    if kind == "platforms":
        return None if platform.system() in value.split(",") else f"requires platform {value}; current {platform.system()}"
    if kind == "model_mode":
        if value == "live_only":
            return "case requires live model execution; rerun with --model-mode live (or TALOS_E2E_MODEL_MODE=live) and configured provider credentials"
        if value == "incomplete":
            return "case is not yet migrated to local mock mode; migrate it to mock fixtures or rerun with --model-mode live"
        if value == "mock":
            supplied = os.environ.get("TALOS_E2E_MOCKLLM_BIN")
            if supplied and not (os.path.isfile(supplied) and os.access(supplied, os.X_OK)):
                return f"TALOS_E2E_MOCKLLM_BIN is not an executable file: {supplied}"
            if not probe([sys.executable, "-c", "import mockllm"]):
                return "ensure mockllm Python helper is on PYTHONPATH (talos-rs/crates/common/llm/mock/python)"
            return None
        return None
    if kind == "mock_handler":
        scripts_dir = str(root.parent / "scripts")
        if scripts_dir not in sys.path:
            sys.path.insert(0, scripts_dir)
        from mock_handlers import has_handler
        return None if has_handler(value) else f"register a mock LLM handler for {value} in talos-e2e/scripts/mock_handlers.py"
    if value == "docker":
        return None if probe(["docker", "info"]) else "start an accessible Docker daemon"
    if value == "multi_computer_auth" and model_mode == "mock":
        return None
    if value in ("cloud", "multi_computer_auth"):
        binary = os.environ.get("TALOS_CLOUD_SERVER_BIN", "cloud-server")
        return None if executable(binary) else "set TALOS_CLOUD_SERVER_BIN to an executable Cloud fixture"
    if value == "model":
        if model_mode == "mock":
            return None
        common = root.parent / "scripts/common.sh"
        return None if probe(["bash", "-c", 'source "$1"; has_real_llm_key', "preflight", str(common)]) else "configure a real provider key in .env (existing has_real_llm_key contract)"
    if value == "chrome":
        binary = os.environ.get("TALOS_E2E_CHROME_BIN", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        return None if executable(binary) else "set TALOS_E2E_CHROME_BIN to installed Chrome"
    if value == "caddy":
        binary = os.environ.get("TALOS_E2E_CADDY_BIN", "caddy")
        return None if executable(binary) else "install Caddy or set TALOS_E2E_CADDY_BIN"
    if value == "display":
        return None if platform.system() != "Linux" or os.environ.get("DISPLAY") else "run native Desktop under xvfb-run -a or provide DISPLAY"
    if value == "connections_image":
        image = os.environ.get("TALOS_E2E_CONNECTIONS_IMAGE", "talos-connections:browser-e2e")
        return None if probe(["docker", "image", "inspect", image]) else "build the current Connections image; see TALOS_E2E_CONNECTIONS_IMAGE"
    if value == "server_image":
        image = os.environ.get("TALOS_E2E_SERVER_IMAGE", "talos-server:browser-e2e")
        return None if probe(["docker", "image", "inspect", image]) else "build the current Server image; see group23 README / TALOS_E2E_SERVER_IMAGE"
    if value == "sandbox":
        if platform.system() == "Linux":
            return None if executable("bwrap") else "install bubblewrap for the native Linux sandbox"
    if value == "standalone_docker" and platform.system() == "Darwin" and os.environ.get("TALOS_E2E_SINGLE_CASE"):
        return None if probe(["docker", "info"]) else "standalone macOS cases also require Docker Linux acceptance"
    return None


def preflight(root, cases, model_mode=None):
    mode = resolve_model_mode(model_mode)
    explicit_single_case = bool(os.environ.get("TALOS_E2E_SINGLE_CASE"))
    dependencies = {("commands", "ps"): set(cases)}
    if platform.system() == "Darwin":
        dependencies[("commands", "lsof")] = set(cases)
    counts = {"free": 0, "mock": 0, "live_only": 0, "incomplete": 0}
    batch_live_only = []
    batch_incomplete = []
    for case in cases:
        req = requirements(root, case, model_mode=mode)
        classification = case_model_classification(req)
        counts[classification] += 1
        if mode == "mock" and classification in ("live_only", "incomplete"):
            if explicit_single_case:
                dependencies.setdefault(("model_mode", classification), set()).add(case)
            else:
                (batch_live_only if classification == "live_only" else batch_incomplete).append(case)
                continue
        if mode == "mock" and classification == "mock":
            dependencies.setdefault(("model_mode", "mock"), set()).add(case)
            dependencies.setdefault(("mock_handler", case), set()).add(case)
        for kind, values in req.items():
            if kind in ("binaries", "model_mode", "live_env"):
                continue
            entries = [",".join(values)] if kind == "platforms" else values
            for value in entries:
                if mode == "mock" and kind == "checks" and value == "model":
                    continue
                dependencies.setdefault((kind, value), set()).add(case)
    summary = (
        f"model_mode={mode} "
        f"(free={counts['free']}, mock={counts['mock']}, "
        f"live_only={counts['live_only']}, incomplete={counts['incomplete']})"
    )
    failures = []
    for (kind, value), affected in sorted(dependencies.items()):
        problem = check_dependency(kind, value, root, model_mode=mode)
        if problem:
            failures.append(f"BLOCKED {kind}:{value}: {problem}\n  cases: {', '.join(sorted(affected))}")
    batch_notices = []
    if batch_live_only:
        batch_notices.append(
            "LIVE_ONLY (not executed in mock mode; rerun with --model-mode live): "
            + ", ".join(sorted(batch_live_only))
        )
    if batch_incomplete:
        batch_notices.append(
            "INCOMPLETE (not executed in mock mode; migrate or rerun with --model-mode live): "
            + ", ".join(sorted(batch_incomplete))
        )
    if failures:
        print(f"Preflight summary: {summary}", file=sys.stderr)
        for notice in batch_notices:
            print(notice, file=sys.stderr)
        print("\n".join(failures), file=sys.stderr)
        return 1
    for notice in batch_notices:
        print(notice)
    if batch_incomplete:
        print(
            f"Preflight INCOMPLETE: {len(cases)} selected scenarios; {summary}; "
            "eligible cases can run, but coverage is incomplete"
        )
        return 3
    print(f"Preflight PASS: {len(cases)} selected scenarios; {summary}; no model calls or services started")
    return 0


def main(argv):
    if sys.version_info < (3, 9):
        raise ValueError("Python 3.9+ is required")
    action, root_arg, *args = argv
    root = Path(root_arg).resolve()
    if action == "select":
        print("\n".join(select(root, *args)))
        return 0
    catalog = discover(root)
    if not args or any(case not in catalog for case in args):
        raise ValueError("Preflight/build selection must come from the discovered catalog")
    if action == "check":
        return preflight(root, args)
    if action == "case-meta":
        mode = resolve_model_mode()
        for case in args:
            req = requirements(root, case, model_mode=mode)
            cls = case_model_classification(req)
            exec_type = case_execution_type(req, model_mode=mode)
            contract_auth = "1" if mode == "mock" and "multi_computer_auth" in req.get("checks", []) else ""
            print(f"{cls}\t{exec_type}\t{contract_auth}")
        return 0
    if action == "binaries":
        mode = resolve_model_mode()
        active_cases = [
            case for case in args
            if not (mode == "mock" and case_model_classification(requirements(root, case)) in ("live_only", "incomplete"))
        ]
        print("\n".join(sorted({binary for case in active_cases for binary in requirements(root, case).get("binaries", [])})))
        return 0
    raise ValueError(f"Unknown runner action: {action}")


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (ValueError, OSError, TypeError) as error:
        print(f"Runner error: {error}", file=sys.stderr)
        sys.exit(2)
