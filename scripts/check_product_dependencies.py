#!/usr/bin/env python3
"""Check isolated product dependency graphs instead of workspace feature unions."""

import subprocess
from pathlib import Path


WORKSPACE = Path(__file__).resolve().parents[1] / "talos-rs"
SERVER_LIBRARIES = {"talos-control-plane", "talos-worker-runtime", "talos-relay-server"}
PERSONAL_PRODUCTS = ("talos-worker", "talos-base", "talos-sdk-embedded", "talos-tui",
                     "app-server", "talos-worker-bin")
ACP_VENDORS = ("codex", "antigravity", "pi", "claude")
ACP_PROVIDERS = {"talos-agent-provider-acp"} | {
    f"talos-agent-provider-{vendor}" for vendor in ACP_VENDORS
}


def dependencies(package: str, *options: str) -> set[str]:
    result = subprocess.run(
        ["cargo", "tree", "--locked", "--edges", "normal,build", "--prefix", "none",
         "--format", "{p}", "-p", package, *options],
        cwd=WORKSPACE, check=False, text=True, capture_output=True,
    )
    if result.returncode:
        raise SystemExit(f"Cannot inspect {package} dependencies:\n{result.stderr}")
    return {line.split()[0] for line in result.stdout.splitlines() if line.strip()}


def check_acp(package: str, graph: set[str], vendors: tuple[str, ...] = ()) -> None:
    expected = {f"talos-agent-provider-{vendor}" for vendor in vendors}
    if vendors:
        expected.add("talos-agent-provider-acp")
    actual = graph & ACP_PROVIDERS
    if actual != expected:
        raise SystemExit(f"{package}: expected ACP Providers {sorted(expected)}, found {sorted(actual)}")
    sdk = {name for name in graph if name.startswith("agent-client-protocol")}
    if not vendors and sdk:
        raise SystemExit(f"{package} forces ACP SDK libraries: {', '.join(sorted(sdk))}")
    if vendors and "agent-client-protocol" not in sdk:
        raise SystemExit(f"{package} must assemble selected ACP Providers through the shared SDK")


def main() -> None:
    for package, forbidden in (
        ("talos-app-protocol", {"agent-protocol", "tonic", "talos-memory"}),
        ("talos-sdk", {"agent-protocol", "tonic", "talos-memory"}),
        ("talos-service", {"agent-client", "talos-tools"}),
        ("talos-agent-swarm", {"talos-service", "talos-store", "talos-coordinator",
                               "talos-worker-runtime", "agent-client", "talos-control-plane"}),
        ("talos-worker", {"talos-service", "talos-coordinator"}),
    ):
        unexpected = dependencies(package) & forbidden
        if unexpected:
            raise SystemExit(f"{package} pulls in implementation dependencies: {', '.join(sorted(unexpected))}")
        print(f"PASS {package}: standalone contract dependencies")

    for package in (*PERSONAL_PRODUCTS, "talos-sdk", "talos-app-server-test-client"):
        for options in ((), ("--no-default-features",)):
            graph = dependencies(package, *options)
            unexpected = graph & SERVER_LIBRARIES
            if unexpected:
                raise SystemExit(f"{package} forces Server libraries: {', '.join(sorted(unexpected))}")
            check_acp(package, graph)
            print(f"PASS {package} {options}: excludes Server and ACP libraries")

    for package in PERSONAL_PRODUCTS:
        for vendors in [(vendor,) for vendor in ACP_VENDORS] + [ACP_VENDORS]:
            features = "acp" if vendors == ACP_VENDORS else f"acp-{vendors[0]}"
            graph = dependencies(package, "--features", features)
            unexpected = graph & SERVER_LIBRARIES
            if unexpected:
                raise SystemExit(f"{package} {features} forces Server libraries: {', '.join(sorted(unexpected))}")
            check_acp(f"{package} {features}", graph, vendors)
            print(f"PASS {package} {features}: only selected ACP Providers and the shared SDK")

    server = dependencies("talos-server")
    check_acp("talos-server", server)
    if server & SERVER_LIBRARIES != SERVER_LIBRARIES:
        raise SystemExit("Talos Server must explicitly assemble control plane, managed runtime and Relay")
    minimal = dependencies("talos-server", "--no-default-features")
    check_acp("talos-server --no-default-features", minimal)
    if minimal & SERVER_LIBRARIES != {"talos-control-plane", "talos-worker-runtime"}:
        raise SystemExit("Minimal Talos Server must retain authority without forcing Relay")
    print("PASS talos-server: full and minimal cloud compositions exclude ACP")

    for features in ("server", "server,relay"):
        graph = dependencies("talos-base", "--no-default-features", "--features", features)
        check_acp(f"talos-base {features}", graph)
        required = {"talos-control-plane", "talos-worker-runtime"}
        if "relay" in features.split(","):
            required.add("talos-relay-server")
        actual = graph & SERVER_LIBRARIES
        if actual != required:
            raise SystemExit(f"Server {features}: expected {sorted(required)}, found {sorted(actual)}")
        print(f"PASS Server {features}: explicit authority and Relay composition without ACP")


if __name__ == "__main__":
    main()
