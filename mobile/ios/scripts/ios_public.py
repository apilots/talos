"""Opt-in iOS Simulator run against a temporary Computer on public Connections."""

import argparse
from contextlib import contextmanager
import getpass
import hashlib
import io
import json
import os
from pathlib import Path
import plistlib
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
from urllib import error, request
import uuid

import yaml

ROOT = Path(__file__).resolve().parents[3]
CLOUD = "https://api.talos.love"
RELAY = "https://connections.talos.love"
HOME = "/home/talos/.talos"


class Failure(Exception):
    """Only fixed labels and numeric HTTP statuses are safe to display."""


class NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def call(base, path, token=None, body=None, method=None):
    headers = {"Content-Type": "application/json", "Accept": "application/json",
               "User-Agent": "Talos-iOS-Acceptance/1.0"}
    if token:
        headers["Authorization"] = "Bearer " + token
    req = request.Request(base + path, json.dumps(body).encode() if body is not None else None,
                          headers, method=method)
    try:
        with request.build_opener(NoRedirect).open(req, timeout=20) as response:
            data = json.load(response)
            return data["data"] if base == RELAY else data
    except error.HTTPError as exc:
        raise Failure(f"{req.get_method()} {path.split('/')[2]} HTTP {exc.code}") from None


def start_computer(image, name, node, credential, provider_key):
    config = yaml.safe_load((ROOT / "conf/talos.yaml").read_text())
    config["gateway"].update(host="127.0.0.1", auth=True)
    config["agent"]["kernel"]["tools"]["sandbox_policy"]["user_permission_mode"] = "ask_for_approval"
    config["connections"].update(base_url=RELAY, registration={
        "issuer": RELAY, "node_id": node, "credential_file": HOME + "/conf/node.credential",
    })
    # Only a short-lived Computer credential and the configured test model key
    # enter this non-root container. No user token, host mount or exposed port.
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as archive:
        for path, value in [("conf/talos.yaml", yaml.safe_dump(config)), ("conf/node.credential", credential),
                            (".env", "TALOS_LLM_DEEPSEEK_API_KEY=" + provider_key + "\n")]:
            item = tarfile.TarInfo(path)
            item.size = len(value.encode())
            item.mode = 0o600
            archive.addfile(item, io.BytesIO(value.encode()))
    return subprocess.Popen([
        "docker", "run", "--rm", "-i", "--pull=never", "--name", name, "--read-only",
        "--user", "10001:10001", "--cap-drop=ALL", "--security-opt=no-new-privileges",
        "--tmpfs", HOME + ":rw,nosuid,nodev,uid=10001,gid=10001,mode=0700,size=512m",
        "--tmpfs", "/tmp:rw,nosuid,nodev,size=128m", "--log-driver=none",
        "-e", "HOME=/tmp/home", "-e", "TALOS_HOME=" + HOME, "-e", "TALOS_CONFIG=" + HOME + "/conf/talos.yaml",
        image, "sh", "-ec", 'tar -xf - -C "$TALOS_HOME"; mkdir -p /tmp/Talos /tmp/home/Talos; echo TALOS_OK >/tmp/Talos/link.txt; exec timeout 420 talos-server',
    ], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL), buf.getvalue()


def index_details(directory, activities, controls=False, captures=None):
    """Review only distinct feature captures, in task order, from the current run."""
    if captures:
        required, optional = captures, ()
    elif controls:
        required = ("job-paused", "goal-resumed", "turn-steered")
        optional = ()
    elif activities:
        required = ("capsules", "subagents", "subagent-live", "subagent-progress", "subagent",
                    "parent", "goal", "loop", "automation")
        optional = ("scheduled", "chat-queue", "chat-locked", "chat-scope", "switcher-pair", "usage")
    else:
        required = ("conversation", "approval", "project-detail", "project", "preferences",
                    "memory-entry", "offline-help")
        optional = ("switcher", "workspace", "project-folders", "memory-day", "maintenance",
                    "files-browser", "files-preview", "usage", "usage-weekly", "follow-up", "instructions",
                    "reasoning", "files", "picker", "staged", "project-add", "project-editor",
                    "mcp-detail", "skill", "settings", "service", "appearance", "language-en", "empty",
                    "project-scope", "create-goal", "create-loop")
    seen = {}
    cards = []
    for name in ("home", "login", "directory", *required, *optional):
        path = directory / (name + ".png")
        if not path.is_file():
            if name in required:
                raise Failure("Missing detail capture: " + name)
            continue
        digest = hashlib.sha256(path.read_bytes()).digest()
        if digest in seen:
            raise Failure(f"Duplicate capture: {name} and {seen[digest]}")
        seen[digest] = name
        if name in required or name in optional:
            label = name.replace("-", " ").title()
            cards.append(f'<a href="{path.name}">{label}<img src="{path.name}" alt="{label}"></a>')
    page = """<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Talos iOS · Session details</title><style>
body{background:#17181b;display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,320px),1fr));
gap:24px;margin:24px;font:16px system-ui}a{color:white;text-decoration:none}
img{display:block;border-radius:24px;margin-top:10px;width:100%}</style>"""
    (directory / "details.html").write_text(page + "".join(cards), encoding="utf-8")


def navigation(args, spec, cmd):
    """Exercise the installed app through XCUI. Revoke only the grant issued by this run."""
    result = args.logs / "navigation.xcresult"
    spec["TalosUITests"].setdefault("EnvironmentVariables", {})["TALOS_UI_ACCEPTANCE"] = "1"

    def launch(target, filename, extra):
        with tempfile.NamedTemporaryFile(dir=args.products, suffix=".xctestrun") as plan:
            plan.write(plistlib.dumps(spec))
            plan.flush()
            command = [plan.name if part == cmd[3] else part for part in cmd[:-1]]
            with (args.logs / filename).open("wb") as log:
                return subprocess.run(command + ["-only-testing:" + target] + extra, cwd=ROOT, stdout=log,
                                      stderr=subprocess.STDOUT, timeout=200).returncode
    try:
        selection = "TalosUITests/NavigationTests/"
        names = (["testAutomationControls"] if args.acceptance == "automation-touch" else
                 ["testSwarmControls"] if args.acceptance == "swarm-control" else
                 ["testSessionSwarm"] if args.acceptance == "swarm" else
                 ["testMessagePhotos"] if args.acceptance == "media" else
                 ["testAgentTeams"] if args.acceptance == "teams" else
                 ["testExistingConversation", "testAccessibility"] if args.acceptance == "interaction" else
                 ["testDock", "testPreferences", "testSearchAndForeground"])
        status = launch(selection + names[0], "touch.log", ["-resultBundlePath", str(result)] +
                        ["-only-testing:" + selection + name for name in names[1:]])
    finally:
        spec["TalosTests"]["EnvironmentVariables"]["TALOS_IOS_ACCEPTANCE"] = "cleanup"
        if launch("TalosTests/LiveConnectionsTests/testClearNavigationGrant", "clear.log", []):
            raise Failure("Navigation grant cleanup")
    captures = args.logs / "captures"
    subprocess.run(["xcrun", "xcresulttool", "export", "attachments", "--path", str(result),
                    "--output-path", str(captures)], check=True, capture_output=True)
    for case in json.loads((captures / "manifest.json").read_text()):
        for item in case["attachments"]:
            name = item["suggestedHumanReadableName"].split("_")[0].split(".")[0]
            if name.startswith(("touch-", "failed-")) and name.replace("-", "").isalnum():
                (args.logs / (name + ".png")).write_bytes((captures / item["exportedFileName"]).read_bytes())
    if status:
        raise Failure("Navigation UI test")



def simulator(args, run, node, token, remove_computer, peer=""):
    template = max(args.products.glob("Talos_iphonesimulator*.xctestrun"), key=lambda file: file.stat().st_mtime_ns)
    spec = plistlib.loads(template.read_bytes())
    spec["TalosTests"].setdefault("EnvironmentVariables", {}).update(
        TALOS_IOS_PROBE_NODE=node, TALOS_IOS_PROBE_RUN=run, TALOS_IOS_COMPUTER=args.computer,
        TALOS_IOS_PEER=peer, TALOS_IOS_ACCEPTANCE=args.acceptance or "", TALOS_IOS_CONTROLS="1" if args.controls else "0",
        TALOS_IOS_ACTIVITIES="1" if args.activities or args.controls else "0")
    with tempfile.NamedTemporaryFile(dir=args.products, suffix=".xctestrun") as plan:
        plan.write(plistlib.dumps(spec))
        plan.flush()
        cmd = ["xcodebuild", "test-without-building", "-xctestrun", plan.name,
               "-destination", "platform=iOS Simulator,id=" + args.simulator,
               "-parallel-testing-enabled", "NO", "-only-testing:TalosTests/LiveConnectionsTests"]
        with (args.logs / "xcode.log").open("wb") as log, subprocess.Popen(
            cmd, stdout=log, stderr=subprocess.STDOUT, cwd=ROOT,
        ) as test:
            try:
                deadline = time.monotonic() + 100
                while time.monotonic() < deadline and test.poll() is None:
                    time.sleep(1)
                    location = subprocess.run(["xcrun", "simctl", "get_app_container", args.simulator,
                                               "love.talos.ios", "data"], capture_output=True, text=True)
                    if location.returncode:
                        continue
                    handoff = Path(location.stdout.strip()) / "Library/Caches" / run
                    if not handoff.is_file():
                        continue
                    grant = json.loads(handoff.read_text())
                    handoff.unlink()
                    if set(grant) != {"session_id", "user_code"}:
                        raise Failure("Unexpected device grant")
                    approval = call(CLOUD, "/v1/auth/device/approve", token, grant)
                    if approval["status"] != "approved":
                        raise Failure("Cloud device approval")
                    print("PASS Simulator device approval", flush=True)
                    break
                else:
                    raise Failure("No Simulator device request")
                # The Simulator can signal lifecycle steps, never a container name or a node ID.
                deadline = time.monotonic() + 320
                offline = handoff.with_suffix(".offline")
                unbind = handoff.with_suffix(".unbind")
                transitions = [
                    ("FIXTURE W06 hide", "/tmp/home/Talos/Delta", "/tmp/Delta-hidden"),
                    ("FIXTURE W06 restore", "/tmp/Delta-hidden", "/tmp/home/Talos/Delta"),
                ]
                while test.poll() is None:
                    if args.acceptance == "workspace" and transitions:
                        marker, source, target = transitions[0]
                        if handoff.with_suffix(".hide" if marker.endswith("hide") else ".restore").is_file():
                            subprocess.run(["docker", "exec", "talos-ios-" + run, "mv", source, target],
                                           capture_output=True, timeout=5, check=True)
                            transitions.pop(0)
                            print(marker, flush=True)
                    if time.monotonic() > deadline:
                        raise Failure("Simulator timeout")
                    if offline.is_file():
                        offline.unlink()
                        subprocess.run(["docker", "stop", "--time", "3", "talos-ios-" + run],
                                       capture_output=True, timeout=15, check=True)
                    if unbind.is_file():
                        unbind.unlink()
                        remove_computer()
                    time.sleep(0.5)
                result = test.returncode
                for screenshot in handoff.parent.glob(run + "-*.png"):
                    page = screenshot.name.removeprefix(run + "-")
                    (args.logs / page).write_bytes(screenshot.read_bytes())
                    screenshot.unlink()
                if result:
                    raise Failure("Simulator XCTest")
                if args.acceptance in ("navigation", "interaction", "teams", "media", "swarm", "swarm-control", "automation-touch"):
                    navigation(args, spec, cmd)
                if args.acceptance:
                    captures = sorted(p.stem for p in args.logs.glob("*.png") if p.stem not in ("login", "directory"))
                    if not captures:
                        raise Failure("Missing acceptance screenshots")
                    index_details(args.logs, False, captures=captures)
                else:
                    index_details(args.logs, args.activities, args.controls)
            finally:
                if test.poll() is None:
                    test.terminate()
    print("PASS iOS sign-in, Keychain restore, Computer selection, Turn, history and logout", flush=True)


@contextmanager
def isolated_computer(args, token, key, display, run):
    name = "talos-ios-" + run
    created = call(RELAY, "/v1/computers", token, {
        "displayName": display, "credentialExpiresAt": int(time.time()) + 600,
    })
    node = str(uuid.UUID(created["node"]["nodeId"]))
    path = "/v1/computers/" + node
    proc = None
    registered = True

    def remove_computer():
        nonlocal registered
        if not registered:
            return
        removed = call(RELAY, path, token, method="DELETE")
        if removed["nodeId"] != node:
            raise Failure("Verify Computer removal")
        registered = False
        print("PASS temporary Computer removed", flush=True)

    try:
        proc, archive = start_computer(args.image, name, node, created["credential"]["token"], key)
        proc.stdin.write(archive)
        proc.stdin.close()
        for _ in range(30):
            time.sleep(2)
            if proc.poll() is not None:
                raise Failure("Isolated Computer exited")
            status = call(RELAY, path, token)
            if status["available"] and status["displayName"] == display:
                break
        else:
            raise Failure("WSS registration timed out")
        print("PASS temporary Computer online via public WSS", flush=True)
        yield node, remove_computer
    finally:
        try:
            if proc is not None:
                subprocess.run(["docker", "rm", "-f", name], capture_output=True, timeout=30)
                proc.wait(timeout=20)
        finally:
            remove_computer()


def run_probe(args, token, key):
    run = str(uuid.uuid4())
    with isolated_computer(args, token, key, args.computer, run) as (node, remove):
        if getattr(args, "acceptance", None) == "workspace":
            subprocess.run(["docker", "exec", "-i", "talos-ios-" + run, "sh", "-ec",
                            "mkdir -p /tmp/home/Talos/Atlas /tmp/home/Talos/Beacon /tmp/home/Talos/Cedar /tmp/home/Talos/Delta "
                            "/tmp/ios-review/skills/ios-review; cat > /tmp/ios-review/skills/ios-review/SKILL.md"],
                           input=b"---\nname: ios-review\ndescription: Local review fixture.\n---\nRead-only documentation.\n",
                           check=True, capture_output=True, timeout=10)
        if args.second_computer:
            with isolated_computer(args, token, key, args.second_computer, str(uuid.uuid4())) as (peer, _):
                simulator(args, run, node, token, remove, peer)
        else:
            simulator(args, run, node, token, remove)


def main():
    from dotenv import dotenv_values

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--computer", default="MacBook Pro · Docker", help="Temporary public Computer display name")
    parser.add_argument("--simulator", required=True, type=lambda value: str(uuid.UUID(value)).upper())
    parser.add_argument("--products", type=Path, required=True)
    parser.add_argument("--image", required=True, help="Trusted, locally built Talos Server image")
    parser.add_argument("--second-computer", help="Also verify isolation against a second temporary Computer")
    scenarios = parser.add_mutually_exclusive_group()
    scenarios.add_argument("--acceptance", choices=["automation-touch", "commands", "automation-control", "swarm-control", "member-work", "members", "media", "swarm", "composer", "workspace", "execution", "navigation", "interaction", "teams"])
    scenarios.add_argument("--controls", action="store_true", help="Verify isolated task controls and active-turn steering")
    scenarios.add_argument("--activities", action="store_true", help="Run live Goal, Loop and child Session checks")
    parser.add_argument("--public-qa", required=True, action="store_true")
    args = parser.parse_args()
    if args.second_computer and not args.activities:
        parser.error("--second-computer requires --activities to keep offline checks isolated")
    os.umask(0o077)
    args.products = args.products.resolve()
    if not list(args.products.glob("Talos_iphonesimulator*.xctestrun")):
        raise Failure("Build Talos for simulator testing first")
    if args.image.startswith("-"):
        raise Failure("Expected a local image name")
    args.image = subprocess.run(["docker", "image", "inspect", "--format", "{{.Id}}", "--", args.image],
                                check=True, capture_output=True, text=True).stdout.strip()
    devices = json.loads(subprocess.check_output(["xcrun", "simctl", "list", "-j", "devices", "booted"]))
    if not any(device["udid"] == args.simulator for runtime, group in devices["devices"].items()
               if ".iOS-" in runtime for device in group):
        raise Failure("Boot the dedicated iPhone Simulator first")
    key = dotenv_values(os.getenv("TALOS_TEST_ENV_TEMPLATE", ROOT / ".env"), interpolate=False).get(
        "TALOS_LLM_DEEPSEEK_API_KEY")
    if not key or any(char.isspace() for char in key):
        raise Failure("Configure a test DeepSeek key")
    (ROOT / "output").mkdir(exist_ok=True)
    args.logs = Path(tempfile.mkdtemp(prefix="ios-parity-", dir=ROOT / "output"))
    print("Local diagnostics", args.logs.relative_to(ROOT), flush=True)
    if not sys.stdin.isatty():
        raise Failure("Interactive login required")
    identifier = input("Cloud QA account: ").strip()
    token = call(CLOUD, "/v1/auth/login", body={
        "identifier": identifier, "password": getpass.getpass("Cloud QA password: ")
    })["access_token"]
    try:
        run_probe(args, token, key)
    finally:
        if not call(CLOUD, "/v1/auth/logout", token, {})["success"]:
            raise Failure("Cloud logout")
        print("PASS Cloud bootstrap logout", flush=True)


def interrupted(signum, frame):
    raise Failure("Interrupted")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    try:
        main()
    except Failure as exc:
        sys.exit(f"FAIL {exc}")
    except Exception as exc:
        sys.exit(f"FAIL {type(exc).__name__}")
