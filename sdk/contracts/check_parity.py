#!/usr/bin/env python3
"""feat-076 S4 CI parity gate: bundle digest, clean regeneration, and S3 evidence aggregator."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shlex
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import positive as generator
import stateful
from wire_schema import referenced_types, rpc_signatures

HERE = Path(__file__).resolve().parent
DEFAULT_REPO_ROOT = HERE.parents[1]

SCHEMA = "talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json"
ENUM_FIELDS = "sdk/contracts/enum-fields.json"
BUNDLE_FILES = (
    "sdk/contracts/behavior.json",
    "sdk/contracts/cases.json",
    ENUM_FIELDS,
    "sdk/contracts/gateway-http.json",
    "sdk/contracts/inventory.json",
    "sdk/contracts/primary-outcomes.json",
    SCHEMA,
)
VERSION_RS_REL = "talos-rs/crates/gateway/app-protocol/src/version.rs"
DEFAULT_REGEN_TOUCHED_FILES = (
    SCHEMA,
    "sdk/typescript/packages/core/src/generated/gateway-client.ts",
)
DEVELOPER_REQUIRED_TARGETS = (
    "rust:linux:remote_client",
    "typescript:node-browser:remote_client",
    "swift:macos:remote_client",
    "kotlin:jvm:remote_client",
)
RELEASE_REQUIRED_TARGETS = (
    "rust:linux:remote_client",
    "typescript:node-browser:remote_client",
    "typescript:electron:remote_client",
    "swift:macos:remote_client",
    "kotlin:jvm:remote_client",
)
GATE_MODE_TARGETS = {
    "developer": DEVELOPER_REQUIRED_TARGETS,
    "release": RELEASE_REQUIRED_TARGETS,
    "custom": (),
}
SUPPORTED_INVENTORY_SCHEMA_VERSIONS = {1}
VALID_PROFILE_STATUSES = {"required", "optional", "unsupported"}
REMOTE_ONLY_SCENARIOS = {"target-isolation-and-logout"}
MAX_FUTURE_SKEW_SECONDS = 300


class ParityError(ValueError):
    """Raised when contract bundle validation fails closed."""


def _read_json(path: Path) -> Any:
    if not path.is_file():
        raise ParityError(f"Missing required contract file: {path}")
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise ParityError(f"Invalid JSON in {path}: {exc}") from exc


def read_rust_protocol_version(repo_root: Path) -> dict[str, int]:
    version_rs = repo_root / VERSION_RS_REL
    if not version_rs.is_file():
        raise ParityError(f"Missing protocol version source: {version_rs}")
    match = re.search(
        r"pub const CURRENT: Self = Self \{ major: (\d+), minor: (\d+)",
        version_rs.read_text(encoding="utf-8"),
    )
    if not match:
        raise ParityError(f"Could not parse CURRENT protocol version from {version_rs}")
    return {"major": int(match.group(1)), "minor": int(match.group(2))}


def _resolve_git_head(repo_root: Path) -> str:
    proc = subprocess.run(
        ["git", "rev-parse", "HEAD"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0 or not proc.stdout.strip():
        raise ParityError("Could not resolve git HEAD; pass --source-rev / --expected-rev explicitly")
    return proc.stdout.strip()


def _validate_inventory(inventory: Any, rust_version: dict[str, int]) -> dict[str, Any]:
    if not isinstance(inventory, dict):
        raise ParityError("inventory.json must be a JSON object")
    schema_version = inventory.get("schemaVersion")
    if schema_version not in SUPPORTED_INVENTORY_SCHEMA_VERSIONS:
        raise ParityError(f"Unsupported inventory schemaVersion: {schema_version!r}")
    proto = inventory.get("protocolVersion")
    if proto != rust_version:
        raise ParityError(f"Inventory protocolVersion {proto!r} != Rust {rust_version!r}")
    profiles = inventory.get("profiles")
    if not isinstance(profiles, dict) or not profiles:
        raise ParityError("inventory.json must define non-empty profiles")
    profile_names = sorted(profiles.keys())

    operations = inventory.get("operations")
    if not isinstance(operations, list) or not operations:
        raise ParityError("inventory.json must define non-empty operations")

    seen_ids: set[str] = set()
    op_map: dict[str, dict[str, str]] = {}
    profile_counts: dict[str, dict[str, int]] = {
        p: {"required": 0, "optional": 0, "unsupported": 0} for p in profile_names
    }
    for op in operations:
        if not isinstance(op, dict):
            raise ParityError("Each inventory operation must be an object")
        op_id = op.get("id")
        if not isinstance(op_id, str) or not op_id:
            raise ParityError(f"Invalid operation id: {op_id!r}")
        if op_id in seen_ids:
            raise ParityError(f"Duplicate operation id in inventory: {op_id!r}")
        seen_ids.add(op_id)
        op_profiles = op.get("profiles")
        if not isinstance(op_profiles, dict):
            raise ParityError(f"Operation {op_id!r} missing profiles classification")
        if set(op_profiles.keys()) != set(profile_names):
            raise ParityError(
                f"Operation {op_id!r} profile keys {sorted(op_profiles.keys())} != {profile_names}"
            )
        for prof, status in op_profiles.items():
            if status not in VALID_PROFILE_STATUSES:
                raise ParityError(f"Operation {op_id!r} has invalid status {status!r} for {prof}")
            profile_counts[prof][status] += 1
        op_map[op_id] = dict(op_profiles)

    counts = inventory.get("counts")
    if not isinstance(counts, dict) or counts.get("totalOperations") != len(operations):
        raise ParityError("inventory.json counts.totalOperations does not match operations length")

    digest = inventory.get("digest")
    if not isinstance(digest, str) or not digest.startswith("sha256:"):
        raise ParityError(f"Invalid inventory digest: {digest!r}")

    return {
        "schemaVersion": schema_version,
        "protocolVersion": proto,
        "fixtureVersion": str(inventory.get("fixtureVersion", "")),
        "inventoryDigest": digest,
        "profiles": profile_names,
        "operations": op_map,
        "summary": {
            "totalOperations": len(operations),
            "classificationPercent": 100.0,
            "counts": counts,
            "byProfile": profile_counts,
        },
    }


def _mandatory_scenarios_by_profile(
    behavior: Any, profiles: list[str]
) -> tuple[str, str, list[str], dict[str, list[str]]]:
    if not isinstance(behavior, dict):
        raise ParityError("behavior.json must be a JSON object")
    contract_version = behavior.get("version")
    protocol = behavior.get("protocol")
    scenarios = behavior.get("scenarios")
    if not isinstance(contract_version, str) or not contract_version:
        raise ParityError("behavior.json missing version")
    if not isinstance(protocol, str) or not protocol:
        raise ParityError("behavior.json missing protocol")
    if not isinstance(scenarios, list) or not scenarios:
        raise ParityError("behavior.json missing scenarios")

    all_ids: list[str] = []
    by_profile: dict[str, list[str]] = {p: [] for p in profiles}
    for sc in scenarios:
        if not isinstance(sc, dict) or not isinstance(sc.get("id"), str) or not sc["id"]:
            raise ParityError(f"Invalid scenario entry in behavior.json: {sc!r}")
        sid = sc["id"]
        if sid in all_ids:
            raise ParityError(f"Duplicate scenario id in behavior.json: {sid!r}")
        all_ids.append(sid)
        explicit_profiles = sc.get("profiles")
        if explicit_profiles is not None:
            if not isinstance(explicit_profiles, list) or not all(
                isinstance(p, str) and p in by_profile for p in explicit_profiles
            ):
                raise ParityError(f"Invalid profiles list on scenario {sid!r}")
            target_profiles = explicit_profiles
        else:
            target_profiles = [
                p for p in profiles if p == "remote_client" or sid not in REMOTE_ONLY_SCENARIOS
            ]
        for prof in target_profiles:
            by_profile[prof].append(sid)
    return contract_version, protocol, all_ids, by_profile


def _remote_requirements(inventory: dict, schema: dict, enum_fields: dict) -> dict[str, dict]:
    """Bind every RPC to its transitive wire types, including shared helpers and enum spellings."""
    specs = {
        op["id"]: {key: value for key, value in op.items() if key not in ("profiles", "id")}
        for op in inventory["operations"] if op["profiles"]["remote_client"] == "required"
    }

    definitions = schema["definitions"]
    requests, responses = rpc_signatures(definitions)

    def components(node):
        if isinstance(node, list):
            return [components(v) for v in node]
        if isinstance(node, dict):
            # Ignore documentation, never a property whose wire name is "description".
            return {k: components(v) for k, v in node.items()
                    if not (k in ("description", "title", "$comment") and isinstance(v, str))}
        return node

    def digest(node):
        data = json.dumps(components(node), sort_keys=True, separators=(",", ":")).encode()
        return hashlib.sha256(data).hexdigest()

    types = {name: (digest([spec, enum_fields.get(name)]), set(referenced_types(spec)))
             for name, spec in definitions.items()}
    for method, spec in specs.items():
        if "rpc" not in spec:
            continue
        signature = [requests[method], responses[method]]
        pending = set(referenced_types(signature))
        reachable = {}
        while pending:
            name = pending.pop()
            fingerprint, children = types[name]
            reachable[name] = fingerprint
            pending.update(children - reachable.keys())
        spec["wireDigest"] = "sha256:" + digest([signature, reachable])
    return specs


def _positive_cases(behavior: dict) -> dict[str, list[str]]:
    return {
        sc["id"]: sorted(sc["examples"]) if "examples" in sc else sc["positiveOperations"]
        for sc in behavior["scenarios"] if "positiveOperations" in sc or "examples" in sc
    }


def _retired_operations(behavior: dict) -> set[str]:
    retired = behavior.get("retiredOperations", {})
    if not isinstance(retired, dict):
        raise ParityError("retiredOperations must be a JSON object")
    for op, reason in retired.items():
        if not op.strip() or not isinstance(reason, str) or not reason.strip():
            raise ParityError("Each retired operation needs an ID and a reason")
    return set(retired)


def _compare_base(repo: Path, rev: str, bundle: dict, errors: list[str]) -> None:
    """Protect existing evidence and require shared cases for new or changed remote routes."""
    def git(*args: str) -> str:
        try:
            return subprocess.check_output(["git", *args], cwd=repo, text=True, stderr=subprocess.PIPE)
        except subprocess.CalledProcessError as exc:
            raise ParityError(f"Cannot read base contract at {rev}: {exc.stderr.strip()}") from exc

    base = git("rev-parse", "--verify", "--end-of-options", rev + "^{commit}").strip()
    inventory = "sdk/contracts/inventory.json"
    behavior = "sdk/contracts/behavior.json"
    files = git("ls-tree", "--name-only", base, "--", inventory, behavior).splitlines()
    if not files:
        return  # First introduction of the contract bundle.
    if len(files) != 2:
        raise ParityError(f"Incomplete base contract at {rev}")
    def previous_file(path):
        return json.loads(git("show", f"{base}:{path}"))

    previous = _remote_requirements(previous_file(inventory), previous_file(SCHEMA), previous_file(ENUM_FIELDS))
    _compare_requirements(previous, previous_file(behavior), bundle, errors)


def _compare_requirements(previous: dict, prior: dict, bundle: dict, errors: list[str]) -> None:
    previous_cases = _positive_cases(prior)
    for sid in sorted(set(prior.get("statefulScenarios", [])) - set(bundle["statefulScenarios"])):
        errors.append(f"Removed stateful scenario: {sid}")
    current = bundle["_remote"]
    cases = bundle["_positive"]
    covered = {op for ids in cases.values() for op in ids}
    retired = bundle["_retired"] - _retired_operations(prior)
    for op in sorted(previous.keys() - current.keys() - retired):
        errors.append(f"Removed or downgraded remote_client requirement: {op}")
    for op, spec in current.items():
        if previous.get(op) != spec and op not in covered:
            errors.append(f"New or changed remote_client operation needs shared positive evidence: {op}")
    for sid, ids in previous_cases.items():
        for op in sorted(set(ids) - set(cases.get(sid, [])) - retired):
            errors.append(f"Lost remote_client evidence for {op} in {sid}")


def _observed_transport(op: str, spec: dict, trace: list, language: str) -> str | None:
    route = spec["http"]
    def segment(part: str) -> str:
        if part == "{resourcePath}":
            return "[^/]+(?:/[^/]+)*"
        return "[^/]+" if part.startswith("{") else re.escape(part)

    pattern = "/".join(segment(part) for part in route["path"].split("/"))
    for req in trace:
        if not isinstance(req, dict):
            continue
        if op == "auth/mcpOauthCallback" and req.get("verifiedURL") == route["path"]:
            return "callback_url"
        if not isinstance(req.get("status"), int):
            continue
        status = req["status"]
        success = status == 101 if "web_socket" in spec["transports"] else 200 <= status < 300
        if not success:
            continue
        method, path = req.get("method"), req.get("path")
        if path == "/v1/app/request":
            body = req.get("body")
            if method != "POST" or not isinstance(body, dict) or not isinstance(body.get("method"), str):
                continue
            if op == "transfer/appRequest":
                return "http_rpc_dispatch"
            if body["method"] == op and (route["source"] == "rpc_dispatch" or (
                language == "rust" and "rpc" in spec and route["scope"] != "root"
            )):
                return "http_rpc_dispatch"
        elif method == route["verb"] and isinstance(path, str) and re.fullmatch(pattern, path):
            if route.get("supportsRange") and status != 206:
                continue
            return f"{method} {route['path']}"
    return None


def compute_bundle_info(repo_root: Path, source_rev: str | None = None) -> dict[str, Any]:
    """Compute canonical digest over inventory + schema + fixtures and validate metadata."""
    repo_root = repo_root.resolve()
    rust_version = read_rust_protocol_version(repo_root)
    hasher = hashlib.sha256()
    file_digests: dict[str, str] = {}
    parsed: dict[str, Any] = {}

    for rel in sorted(BUNDLE_FILES):
        path = repo_root / rel
        parsed[rel] = _read_json(path)
        raw = path.read_bytes()
        file_digests[rel] = f"sha256:{hashlib.sha256(raw).hexdigest()}"
        hasher.update(f"{rel}\n{len(raw)}\n".encode("utf-8"))
        hasher.update(raw)
        hasher.update(b"\n")

    behavior = stateful.expand(parsed["sdk/contracts/behavior.json"])
    names = behavior["statefulScenarios"]
    if sorted(names) != sorted([*stateful.flows(), *stateful.schedules(), "write-uncertain-reconcile"]):
        raise ParityError("Stateful scenario manifest differs from generated schedules")
    hasher.update(json.dumps(behavior, sort_keys=True, separators=(",", ":")).encode())
    inv_info = _validate_inventory(parsed["sdk/contracts/inventory.json"], rust_version)
    contract_version, protocol, all_scenarios, mandatory_by_profile = _mandatory_scenarios_by_profile(
        behavior, inv_info["profiles"]
    )
    retired = _retired_operations(behavior)
    if active := retired.intersection(inv_info["operations"]):
        raise ParityError(f"Retired operations still in inventory: {sorted(active)}")
    remote = _remote_requirements(parsed["sdk/contracts/inventory.json"], parsed[SCHEMA], parsed[ENUM_FIELDS])
    positive = _positive_cases(behavior)
    positive[generator.SCENARIO] = generator.remaining(parsed["sdk/contracts/inventory.json"], parsed["sdk/contracts/behavior.json"])
    flow_routes = {op["id"]: op for op in parsed["sdk/contracts/inventory.json"]["operations"] if op["id"] in stateful.operations()}
    # Verify the shared dispatch channel on the flows that use RPC-only routes.
    positive[generator.SCENARIO].remove("transfer/appRequest")
    for sid, waves in stateful.flows().items():
        if any(flow_routes[op]["http"]["source"] == "rpc_dispatch"
               for wave in waves for op, _, _ in wave):
            positive.setdefault(sid, []).append("transfer/appRequest")
    for sid, ids in positive.items():
        if (sid not in mandatory_by_profile["remote_client"] or not isinstance(ids, list) or not ids
                or not all(isinstance(op, str) and op in remote for op in ids) or len(set(ids)) != len(ids)):
            raise ParityError(f"Invalid remote_client positiveOperations for {sid}: {ids!r}")
    resolved_rev = source_rev if source_rev is not None else _resolve_git_head(repo_root)
    if not resolved_rev or resolved_rev == "unknown":
        raise ParityError(f"Invalid source revision: {resolved_rev!r}")

    return {
        "bundleDigest": f"sha256:{hasher.hexdigest()}",
        "inventoryDigest": inv_info["inventoryDigest"],
        "inventorySchemaVersion": inv_info["schemaVersion"],
        "protocolVersion": inv_info["protocolVersion"],
        "fixtureVersion": inv_info["fixtureVersion"],
        "contractVersion": contract_version,
        "protocol": protocol,
        "sourceRevision": resolved_rev,
        "files": file_digests,
        "profiles": inv_info["profiles"],
        "allScenarios": all_scenarios,
        "statefulScenarios": names,
        "mandatoryScenarios": mandatory_by_profile,
        "inventorySummary": inv_info["summary"],
        "_operations": inv_info["operations"],
        "_recovery": {sc["id"]: sc for sc in behavior["scenarios"]
                      if "streams" in sc or sc["id"] == "write-uncertain-reconcile"},
        "_flowRoutes": flow_routes,
        "_remote": remote,
        "_retired": retired,
        "_positive": positive,
    }


def _git_status_porcelain(repo_root: Path) -> list[str]:
    proc = subprocess.run(
        ["git", "status", "--porcelain=v1", "--untracked-files=all"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise ParityError(f"git status failed: {proc.stderr.strip()}")
    return [line for line in proc.stdout.splitlines() if line.strip()]


def check_clean_regeneration(
    repo_root: Path,
    command: list[str] | None = None,
    runs: int = 2,
    verify_touched: list[str] | None = None,
) -> dict[str, Any]:
    """Verify clean checkout regeneration, generator execution, and determinism (including untracked files)."""
    repo_root = repo_root.resolve()
    cmd = command or ["just", "gen-app-protocol"]
    if runs < 1:
        raise ParityError("runs must be >= 1")
    touched_rels = (
        list(verify_touched)
        if verify_touched is not None
        else (list(DEFAULT_REGEN_TOUCHED_FILES) if cmd == ["just", "gen-app-protocol"] else [])
    )

    errors: list[str] = []
    dirty_before = _git_status_porcelain(repo_root)
    if dirty_before:
        errors.append(
            f"Working tree is not clean before regeneration ({len(dirty_before)} entries): {dirty_before}"
        )
        return {
            "passed": False,
            "command": cmd,
            "runs": runs,
            "verifiedTouched": touched_rels,
            "dirtyBefore": dirty_before,
            "dirtyAfter": dirty_before,
            "errors": errors,
        }

    dirty_after: list[str] = []
    for run_idx in range(1, runs + 1):
        before_mtimes: dict[str, int] = {}
        missing_touched = False
        for rel in touched_rels:
            target = repo_root / rel
            if not target.is_file():
                errors.append(f"Expected generated file missing before run {run_idx}/{runs}: {rel}")
                missing_touched = True
            else:
                before_mtimes[rel] = target.stat().st_mtime_ns
        if missing_touched:
            break
        if before_mtimes:
            time.sleep(0.01)

        proc = subprocess.run(cmd, cwd=repo_root, capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            errors.append(
                f"Regeneration run {run_idx}/{runs} failed (exit {proc.returncode}): "
                f"{(proc.stderr or proc.stdout).strip()[:400]}"
            )
            break

        for rel, prev_mtime in before_mtimes.items():
            target = repo_root / rel
            if not target.is_file():
                errors.append(f"Run {run_idx}/{runs} deleted expected generated file: {rel}")
            elif target.stat().st_mtime_ns <= prev_mtime:
                errors.append(
                    f"Run {run_idx}/{runs} did not rewrite expected generated file: {rel} "
                    "(app-protocol generator may have been skipped)"
                )

        dirty_after = _git_status_porcelain(repo_root)
        if dirty_after:
            untracked = [line[3:] for line in dirty_after if line.startswith("?? ")]
            changed = [line for line in dirty_after if not line.startswith("?? ")]
            if changed:
                errors.append(f"Run {run_idx}/{runs} produced modified/deleted files: {changed}")
            if untracked:
                errors.append(f"Run {run_idx}/{runs} produced untracked new files: {untracked}")
        if errors:
            break

    return {
        "passed": not errors,
        "command": cmd,
        "runs": runs,
        "verifiedTouched": touched_rels,
        "dirtyBefore": dirty_before,
        "dirtyAfter": dirty_after,
        "errors": errors,
    }


def _parse_target(spec: str, valid_profiles: set[str]) -> tuple[str, str, str]:
    parts = spec.split(":")
    if len(parts) != 3 or any(not p or p == "unknown" for p in parts):
        raise ParityError(f"Target must be 'language:platform:profile', got {spec!r}")
    lang, plat, prof = parts
    if prof not in valid_profiles:
        raise ParityError(f"Unknown profile {prof!r} in target {spec!r}; valid: {sorted(valid_profiles)}")
    return lang, plat, prof


def _parse_iso_utc(raw: str) -> datetime:
    normalized = raw[:-1] + "+00:00" if raw.endswith("Z") else raw
    dt = datetime.fromisoformat(normalized)
    if dt.tzinfo is None:
        raise ValueError("Timestamp must include timezone (UTC/offset)")
    return dt.astimezone(timezone.utc)


def _validate_protocol_version(
    report_pv: Any, expected_pv: dict[str, int], label: str, errors: list[str]
) -> bool:
    """Validate optional report protocolVersion; return True if compatible older minor."""
    if report_pv is None:
        return False
    if (
        not isinstance(report_pv, dict)
        or not isinstance(report_pv.get("major"), int)
        or isinstance(report_pv.get("major"), bool)
        or not isinstance(report_pv.get("minor"), int)
        or isinstance(report_pv.get("minor"), bool)
    ):
        errors.append(f"{label}: malformed protocolVersion {report_pv!r}")
        return False
    major, minor = report_pv["major"], report_pv["minor"]
    if major != expected_pv["major"] or minor < 0 or minor > expected_pv["minor"]:
        errors.append(
            f"{label}: unsupported protocolVersion {major}.{minor} "
            f"(expected major {expected_pv['major']}, minor <= {expected_pv['minor']})"
        )
        return False
    return minor < expected_pv["minor"]


def _validate_exclusions(
    raw_exclusions: list[tuple[str, Any]],
    operations: dict[str, dict[str, str]],
    valid_profiles: set[str],
    all_scenarios: set[str],
    errors: list[str],
) -> list[dict[str, str]]:
    validated: list[dict[str, str]] = []
    seen_keys: set[tuple[str, str]] = set()

    for source_label, entry in raw_exclusions:
        if not isinstance(entry, dict):
            errors.append(f"{source_label}: exclusion entry must be an object")
            continue
        if "scenario" in entry:
            errors.append(
                f"{source_label}: mandatory S3 scenario {entry.get('scenario')!r} cannot be excluded"
            )
            continue
        target = entry.get("target")
        operation = entry.get("operation")
        owner = entry.get("owner")
        reason = entry.get("reason")
        unsupported_test = entry.get("unsupportedTest")

        if not isinstance(target, str) or not target:
            errors.append(f"{source_label}: exclusion missing target")
            continue
        try:
            _, _, profile = _parse_target(target, valid_profiles)
        except ParityError as exc:
            errors.append(f"{source_label}: invalid exclusion target: {exc}")
            continue

        if not isinstance(operation, str) or not operation:
            errors.append(f"{source_label}: exclusion for {target} missing operation")
            continue
        if operation in all_scenarios:
            errors.append(f"{source_label}: mandatory scenario {operation!r} cannot be excluded")
            continue
        if operation not in operations:
            errors.append(f"{source_label}: exclusion references unknown operation {operation!r}")
            continue

        classification = operations[operation][profile]
        if classification == "required":
            errors.append(
                f"{source_label}: cannot exclude required operation {operation!r} for profile {profile!r}"
            )
            continue

        missing_meta = [
            field
            for field, val in (
                ("owner", owner),
                ("reason", reason),
                ("unsupportedTest", unsupported_test),
            )
            if not isinstance(val, str) or not val.strip()
        ]
        if missing_meta:
            errors.append(
                f"{source_label}: exclusion for {target}/{operation} missing {', '.join(missing_meta)}"
            )
            continue

        key = (target, operation)
        if key in seen_keys:
            errors.append(f"{source_label}: duplicate exclusion for {target}/{operation}")
            continue
        seen_keys.add(key)
        validated.append(
            {
                "target": target,
                "operation": operation,
                "classification": classification,
                "owner": owner.strip(),
                "reason": reason.strip(),
                "unsupportedTest": unsupported_test.strip(),
            }
        )
    return validated


def aggregate_reports(
    repo_root: Path,
    report_paths: list[Path],
    required_targets: list[str],
    expected_rev: str | None = None,
    exclusions_path: Path | None = None,
    max_age_seconds: int | None = None,
    now: datetime | None = None,
    gate_mode: str = "custom",
    base_rev: str | None = None,
) -> dict[str, Any]:
    """Validate and aggregate S3 conformance reports into one fail-closed parity report."""
    if gate_mode not in GATE_MODE_TARGETS:
        raise ParityError(f"Unknown gate_mode {gate_mode!r}; valid: {sorted(GATE_MODE_TARGETS)}")
    bundle = compute_bundle_info(repo_root, source_rev=expected_rev)
    valid_profiles = set(bundle["profiles"])
    all_scenarios = set(bundle["allScenarios"])
    operations = bundle["_operations"]
    now_utc = (now or datetime.now(timezone.utc)).astimezone(timezone.utc)

    errors: list[str] = []
    if base_rev:
        _compare_base(repo_root, base_rev, bundle, errors)
    parsed_required: list[str] = []
    for preset_spec in GATE_MODE_TARGETS[gate_mode]:
        lang, plat, prof = _parse_target(preset_spec, valid_profiles)
        key = f"{lang}:{plat}:{prof}"
        if key not in parsed_required:
            parsed_required.append(key)
    for spec in required_targets:
        try:
            lang, plat, prof = _parse_target(spec, valid_profiles)
            key = f"{lang}:{plat}:{prof}"
            if key in parsed_required:
                if gate_mode == "custom":
                    errors.append(f"Duplicate required target: {key}")
            else:
                parsed_required.append(key)
        except ParityError as exc:
            errors.append(str(exc))

    if not parsed_required:
        errors.append("At least one required target must be specified")
    if not report_paths:
        errors.append("No S3 conformance reports supplied")

    raw_exclusions: list[tuple[str, Any]] = []
    if exclusions_path is not None:
        if not exclusions_path.is_file():
            errors.append(f"Missing exclusions file: {exclusions_path}")
        else:
            try:
                loaded_excl = json.loads(exclusions_path.read_text(encoding="utf-8"))
                if not isinstance(loaded_excl, list):
                    errors.append(f"Exclusions file {exclusions_path} must be a JSON array")
                else:
                    for item in loaded_excl:
                        raw_exclusions.append((str(exclusions_path), item))
            except json.JSONDecodeError as exc:
                errors.append(f"Invalid JSON in exclusions file {exclusions_path}: {exc}")

    targets_summary: dict[str, dict[str, Any]] = {}
    for report_path in report_paths:
        label = str(report_path)
        if not report_path.is_file():
            errors.append(f"{label}: report file not found")
            continue
        try:
            data = json.loads(report_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            errors.append(f"{label}: invalid JSON ({exc})")
            continue
        if not isinstance(data, dict):
            errors.append(f"{label}: report root must be a JSON object")
            continue

        if data.get("coverageEligible") is not True:
            errors.append(f"{label}: coverageEligible must be true")
        if data.get("skipped") is True or data.get("status") == "skipped":
            errors.append(f"{label}: skipped reports are rejected")

        if data.get("contractVersion") != bundle["contractVersion"]:
            errors.append(
                f"{label}: unsupported contractVersion {data.get('contractVersion')!r} "
                f"(expected {bundle['contractVersion']!r})"
            )
        if data.get("protocol") != bundle["protocol"]:
            errors.append(
                f"{label}: unsupported protocol {data.get('protocol')!r} "
                f"(expected {bundle['protocol']!r})"
            )
        compatible_older = _validate_protocol_version(
            data.get("protocolVersion"), bundle["protocolVersion"], label, errors
        )

        if data.get("bundleDigest") != bundle["bundleDigest"]:
            errors.append(
                f"{label}: bundleDigest mismatch {data.get('bundleDigest')!r} "
                f"!= {bundle['bundleDigest']!r}"
            )
        if "inventoryDigest" in data and data.get("inventoryDigest") != bundle["inventoryDigest"]:
            errors.append(
                f"{label}: inventoryDigest mismatch {data.get('inventoryDigest')!r} "
                f"!= {bundle['inventoryDigest']!r}"
            )

        client_rev = data.get("clientRevision")
        if not isinstance(client_rev, str) or not client_rev or client_rev == "unknown":
            errors.append(f"{label}: missing or unknown clientRevision")
        elif client_rev != bundle["sourceRevision"]:
            errors.append(
                f"{label}: stale clientRevision {client_rev!r} != expected {bundle['sourceRevision']!r}"
            )
        if "sourceRevision" in data and data.get("sourceRevision") != bundle["sourceRevision"]:
            errors.append(
                f"{label}: stale sourceRevision {data.get('sourceRevision')!r} "
                f"!= expected {bundle['sourceRevision']!r}"
            )

        generated_at = data.get("generatedAt")
        if generated_at is not None:
            if not isinstance(generated_at, str):
                errors.append(f"{label}: generatedAt must be an ISO-8601 string")
            else:
                try:
                    ts = _parse_iso_utc(generated_at)
                    age_s = (now_utc - ts).total_seconds()
                    if age_s < -MAX_FUTURE_SKEW_SECONDS:
                        errors.append(f"{label}: generatedAt {generated_at!r} is in the future")
                    elif max_age_seconds is not None and age_s > max_age_seconds:
                        errors.append(
                            f"{label}: stale report age {int(age_s)}s exceeds max {max_age_seconds}s"
                        )
                except ValueError as exc:
                    errors.append(f"{label}: invalid generatedAt {generated_at!r} ({exc})")
        elif max_age_seconds is not None:
            errors.append(f"{label}: missing generatedAt required by --max-age-seconds")

        lang = data.get("language")
        plat = data.get("platform")
        prof = data.get("profile")
        if not all(isinstance(v, str) and v and v != "unknown" for v in (lang, plat, prof)):
            errors.append(f"{label}: invalid language/platform/profile ({lang!r}, {plat!r}, {prof!r})")
            continue
        if prof not in valid_profiles:
            errors.append(f"{label}: unknown profile {prof!r}; valid: {sorted(valid_profiles)}")
            continue

        target_key = f"{lang}:{plat}:{prof}"
        if target_key in targets_summary:
            errors.append(f"{label}: duplicate report for target {target_key}")
            continue

        if "exclusions" in data:
            if not isinstance(data["exclusions"], list):
                errors.append(f"{label}: exclusions must be a JSON array")
            else:
                for item in data["exclusions"]:
                    entry = dict(item) if isinstance(item, dict) else item
                    if isinstance(entry, dict) and "target" not in entry:
                        entry["target"] = target_key
                    raw_exclusions.append((label, entry))

        results = data.get("results")
        if not isinstance(results, list) or not results:
            errors.append(f"{label}: missing or empty results list")
            continue

        seen_scenarios: set[str] = set()
        passed_scenarios: list[str] = []
        evidence: dict[str, dict[str, str]] = {}
        for idx, res in enumerate(results):
            if not isinstance(res, dict):
                errors.append(f"{label}: result[{idx}] must be an object")
                continue
            sid = res.get("scenario")
            if not isinstance(sid, str) or sid not in all_scenarios:
                errors.append(f"{label}: unknown scenario {sid!r}")
                continue
            if sid in seen_scenarios:
                errors.append(f"{label}: duplicate scenario {sid!r}")
                continue
            seen_scenarios.add(sid)

            if res.get("skipped") is True or res.get("status") == "skipped" or res.get("passed") is None:
                errors.append(f"{label}: scenario {sid!r} was skipped")
                continue
            res_errors = res.get("errors")
            if not isinstance(res_errors, list):
                errors.append(f"{label}: scenario {sid!r} missing errors list")
                continue
            if res.get("passed") is not True or res_errors:
                errors.append(f"{label}: scenario {sid!r} failed: {res_errors}")
                continue
            passed_scenarios.append(sid)
            if prof == "remote_client":
                trace = res.get("trace")
                if sid in bundle["_recovery"]:
                    issue = stateful.check_reads(bundle["_recovery"][sid], trace or [], lang == "rust")
                    if issue:
                        errors.append(f"{target_key}: {sid} {issue}")
                if sid in stateful.flows():
                    pending = list(trace or [])
                    for wave in stateful.flows()[sid]:
                        calls, pending = pending[:len(wave)], pending[len(wave):]
                        for op, _, _ in wave:
                            spec = bundle["_flowRoutes"][op]
                            for call in calls:
                                if _observed_transport(op, spec, [call], lang):
                                    calls.remove(call)
                                    break
                            else:
                                errors.append(f"{target_key}: {sid} missing ordered call {op}")
                    if pending:
                        errors.append(f"{target_key}: {sid} has unexpected calls")
                for op in bundle["_positive"].get(sid, []):
                    transport = _observed_transport(
                        op, bundle["_remote"][op], trace if isinstance(trace, list) else [], lang
                    )
                    if transport:
                        evidence.setdefault(op, {})[sid] = transport
                    else:
                        errors.append(f"{target_key}: {sid} missing successful request for {op}")

        if data.get("passed") is not True:
            errors.append(f"{label}: report passed flag is not true")

        mandatory = bundle["mandatoryScenarios"][prof]
        missing_scenarios = [s for s in mandatory if s not in seen_scenarios]
        if missing_scenarios:
            errors.append(
                f"{label}: target {target_key} missing mandatory scenarios: {missing_scenarios}"
            )

        targets_summary[target_key] = {
            "language": lang,
            "platform": plat,
            "profile": prof,
            "clientRevision": client_rev,
            "bundleDigest": data.get("bundleDigest"),
            "compatibleOlderClient": compatible_older,
            "mandatoryScenarios": mandatory,
            "passedScenarios": passed_scenarios,
            "reportPath": label,
        }
        if prof == "remote_client":
            if set(bundle["_remote"]) != set(evidence):
                errors.append(f"{target_key}: incomplete operation evidence")
            targets_summary[target_key]["statefulScenarios"] = sorted(
                set(passed_scenarios).intersection(bundle["statefulScenarios"])
            )
            targets_summary[target_key]["positiveOperations"] = evidence
            targets_summary[target_key]["unverifiedRequiredOperations"] = sorted(
                bundle["_remote"].keys() - evidence.keys()
            )

    for req_target in parsed_required:
        if req_target not in targets_summary:
            errors.append(f"Missing required target report: {req_target}")

    validated_exclusions = _validate_exclusions(
        raw_exclusions, operations, valid_profiles, all_scenarios, errors
    )

    return {
        "passed": not errors,
        "gateMode": gate_mode,
        "bundleDigest": bundle["bundleDigest"],
        "inventoryDigest": bundle["inventoryDigest"],
        "protocolVersion": bundle["protocolVersion"],
        "contractVersion": bundle["contractVersion"],
        "protocol": bundle["protocol"],
        "sourceRevision": bundle["sourceRevision"],
        "inventorySummary": bundle["inventorySummary"],
        "requiredTargets": parsed_required,
        "remoteRequirements": bundle["_remote"],
        "baseRevision": base_rev,
        "targets": targets_summary,
        "exclusions": validated_exclusions,
        "errors": errors,
    }


def _public_bundle(bundle: dict[str, Any]) -> dict[str, Any]:
    return {k: v for k, v in bundle.items() if not k.startswith("_")}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=DEFAULT_REPO_ROOT)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_bundle = sub.add_parser("bundle", help="Compute and print canonical contract bundle metadata")
    p_bundle.add_argument("--source-rev", help="Explicit source revision (defaults to git HEAD)")
    p_bundle.add_argument("--out", type=Path, help="Optional path to write JSON output")

    p_regen = sub.add_parser(
        "check-regen",
        help="Verify deterministic clean regeneration with just gen-app-protocol (including untracked files)",
    )
    p_regen.add_argument(
        "--command",
        default="just gen-app-protocol",
        help="Regeneration command to execute (default: 'just gen-app-protocol')",
    )
    p_regen.add_argument(
        "--runs",
        type=int,
        default=2,
        help="Number of consecutive regeneration runs to verify determinism (default: 2)",
    )
    p_regen.add_argument(
        "--verify-touched",
        dest="verify_touched",
        action="append",
        default=None,
        help="Relative path expected to be rewritten on every run (defaults to app-protocol schema and TS client)",
    )

    p_agg = sub.add_parser(
        "aggregate",
        help="Validate and aggregate S3 conformance reports into one fail-closed parity report",
    )
    p_agg.add_argument(
        "--mode",
        choices=sorted(GATE_MODE_TARGETS.keys()),
        default="custom",
        help="Gate preset: 'developer' (S3 smoke matrix), 'release' (Stage 7 full matrix), or 'custom' (--require)",
    )
    p_agg.add_argument("--report", dest="reports", action="append", type=Path, default=[])
    p_agg.add_argument(
        "--require",
        dest="required",
        action="append",
        default=[],
        help="Required target as language:platform:profile (repeatable)",
    )
    p_agg.add_argument("--base-rev", help="Compare required remote operations and shared evidence with this ref")
    p_agg.add_argument("--expected-rev", help="Expected git source revision (defaults to git HEAD)")
    p_agg.add_argument("--exclusions", type=Path, help="Optional JSON file of explicit exclusions")
    p_agg.add_argument("--max-age-seconds", type=int, help="Optional maximum report age in seconds")
    p_agg.add_argument("--out", type=Path, help="Optional path to write aggregated JSON report")

    args = parser.parse_args(argv)
    try:
        if args.cmd == "bundle":
            out = _public_bundle(compute_bundle_info(args.repo_root, source_rev=args.source_rev))
            rendered = json.dumps(out, indent=2) + "\n"
            if args.out:
                args.out.write_text(rendered, encoding="utf-8")
            print(rendered, end="")
            return 0
        if args.cmd == "check-regen":
            out = check_clean_regeneration(
                args.repo_root,
                command=shlex.split(args.command),
                runs=args.runs,
                verify_touched=args.verify_touched,
            )
            print(json.dumps(out, indent=2))
            return 0 if out["passed"] else 1
        if args.cmd == "aggregate":
            out = aggregate_reports(
                repo_root=args.repo_root,
                report_paths=args.reports,
                required_targets=args.required,
                expected_rev=args.expected_rev,
                exclusions_path=args.exclusions,
                max_age_seconds=args.max_age_seconds,
                gate_mode=args.mode,
                base_rev=args.base_rev,
            )
            rendered = json.dumps(out, indent=2) + "\n"
            if args.out:
                args.out.write_text(rendered, encoding="utf-8")
            print(rendered, end="")
            return 0 if out["passed"] else 1
    except ParityError as exc:
        print(json.dumps({"passed": False, "errors": [str(exc)]}, indent=2), file=sys.stderr)
        return 1
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
