#!/usr/bin/env python3
"""Check isolated product dependency graphs instead of workspace feature unions."""

import subprocess
from pathlib import Path


WORKSPACE = Path(__file__).resolve().parents[1] / "talos-rs"
RETIRED_LIBRARIES = {"talos-control-plane", "agent-client", "agent-pb", "talos-coordinator",
                     "talos-worker", "talos-channel"}
SERVER_LIBRARIES = {"talos-control-plane", "talos-relay-server"}
PERSONAL_PRODUCTS = ("talos-base", "talos-sdk-embedded", "talos-tui",
                     "app-server")
CONNECTIONS_FORBIDDEN = RETIRED_LIBRARIES | {"talos-store", "talos-service",
                                             "talos-tools"}
ACP_VENDORS = ("codex", "antigravity", "pi", "claude")
ACP_PROVIDERS = {"talos-agent-provider-acp"} | {
    f"talos-agent-provider-{vendor}" for vendor in ACP_VENDORS
}
CONCRETE_LLM_PROVIDERS = {
    f"talos-llm-{vendor}"
    for vendor in ("anthropic", "bailian", "deepseek", "ollama", "openai", "openrouter")
}
SERVICE_TRANSITIVE_FORBIDDEN = (
    RETIRED_LIBRARIES
    | ACP_PROVIDERS
    | {"talos-agent-provider-kernel"}
    | CONCRETE_LLM_PROVIDERS
    | {"talos-system-info", "talos-upgrade"}
)
SERVICE_DIRECT_FORBIDDEN = SERVICE_TRANSITIVE_FORBIDDEN | {"talos-tools-sandbox"}


TRANSPORT_IMPLEMENTATIONS = {"talos-gateway-http", "talos-app-server", "talos-sdk-embedded"}
STATELESS_AGENTS = {"talos-agent", "talos-agent-kernel", "talos-agent-provider-kernel"} | ACP_PROVIDERS
EXECUTION_LAYERS = STATELESS_AGENTS | {"talos-harness"}
GATEWAY_FORBIDDEN = EXECUTION_LAYERS | {"talos-agents", "talos-store", "agent-protocol", "sqlx"}
PRODUCT_LAYERS = TRANSPORT_IMPLEMENTATIONS | {
    "talos-agents", "talos-service", "talos-gateway", "talos-base", "talos-sdk", "talos-app-protocol",
    "talos-connections", "talos-relay-server", "talos-tui",
    "talos-swarm",
}
MODEL_LAYERS = CONCRETE_LLM_PROVIDERS | {"talos-llm-provider"}
EVENT_CONTRACTS = {"talos-agent-api", "agent-protocol", "talos-types"}
DIRECT_FORBIDDEN = {
    "talos-swarm": (PRODUCT_LAYERS - {"talos-swarm"}) | EXECUTION_LAYERS | MODEL_LAYERS
    | {"talos-store", "sqlx", "agent-protocol", "talos-tools", "tokio", "reqwest"},
    **{package: GATEWAY_FORBIDDEN | {"talos-service"} for package in TRANSPORT_IMPLEMENTATIONS},
    "talos-gateway": GATEWAY_FORBIDDEN,
    "talos-agents": (PRODUCT_LAYERS - {"talos-agents"}) | EXECUTION_LAYERS | MODEL_LAYERS | {"sqlx"},
    "talos-store": PRODUCT_LAYERS | EXECUTION_LAYERS | MODEL_LAYERS,
    "talos-harness": PRODUCT_LAYERS | MODEL_LAYERS | (STATELESS_AGENTS - {"talos-agent"})
    | {"sqlx", "talos-files", "talos-memory"},
    **{package: PRODUCT_LAYERS | {"talos-harness", "talos-store", "sqlx"} for package in STATELESS_AGENTS},
    **{package: PRODUCT_LAYERS | EXECUTION_LAYERS | {"talos-store", "sqlx"}
       for package in MODEL_LAYERS},
    **{package: PRODUCT_LAYERS | EXECUTION_LAYERS | MODEL_LAYERS | {"talos-store", "sqlx"}
       for package in EVENT_CONTRACTS},
}


def check_direct_boundaries() -> None:
    # A transport reaches Service transitively through Gateway. Only direct
    # production edges matter here, including optional host integrations.
    for package, forbidden in sorted(DIRECT_FORBIDDEN.items()):
        # Gateway and its transports must reach Swarm rules through Service.
        if package in TRANSPORT_IMPLEMENTATIONS | {"talos-gateway"}:
            forbidden = forbidden | {"talos-swarm"}
        unexpected = dependencies(package, "--depth", "1", "--all-features") & forbidden
        if unexpected:
            raise SystemExit(f"{package} crosses a product boundary: {', '.join(sorted(unexpected))}")
    print("PASS direct Gateway, transport, Store, Agent, event contract and model dependencies")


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


def check_no_retired(package: str, graph: set[str]) -> None:
    unexpected = graph & RETIRED_LIBRARIES
    if unexpected:
        raise SystemExit(f"{package} pulls in retired libraries: {', '.join(sorted(unexpected))}")


def main() -> None:
    check_direct_boundaries()
    for package, forbidden in (
        ("talos-app-protocol", {"agent-protocol", "tonic", "talos-memory"}),
        ("talos-sdk", {"agent-protocol", "tonic", "talos-memory"}),
        ("talos-service", SERVICE_TRANSITIVE_FORBIDDEN),
        ("talos-agent", {"sqlx", "talos-store"}),
        ("talos-agent-provider-kernel", {"sqlx", "talos-store"}),
    ):
        unexpected = dependencies(package) & forbidden
        if unexpected:
            raise SystemExit(f"{package} pulls in implementation dependencies: {', '.join(sorted(unexpected))}")
        print(f"PASS {package}: standalone contract dependencies")

    for package in ("talos-service", *PERSONAL_PRODUCTS, "talos-sdk", "talos-app-server-test-client"):
        for options in ((), ("--no-default-features",)):
            graph = dependencies(package, *options)
            check_no_retired(f"{package} {options}", graph)
            unexpected = graph & SERVER_LIBRARIES
            if unexpected:
                raise SystemExit(f"{package} forces Server libraries: {', '.join(sorted(unexpected))}")
            check_acp(package, graph)
            if package == "talos-service":
                unexpected_service = graph & SERVICE_TRANSITIVE_FORBIDDEN
                unexpected_direct = dependencies(package, *options, "--depth", "1") & SERVICE_DIRECT_FORBIDDEN
                unexpected_all = unexpected_service | unexpected_direct
                if unexpected_all:
                    raise SystemExit(
                        f"{package} {options} pulls in concrete/assembly dependencies: "
                        f"{', '.join(sorted(unexpected_all))}"
                    )
            print(f"PASS {package} {options}: excludes Server, retired, and ACP libraries")

    for package in PERSONAL_PRODUCTS:
        for vendors in [(vendor,) for vendor in ACP_VENDORS] + [ACP_VENDORS]:
            features = "acp" if vendors == ACP_VENDORS else f"acp-{vendors[0]}"
            graph = dependencies(package, "--features", features)
            check_no_retired(f"{package} {features}", graph)
            unexpected = graph & SERVER_LIBRARIES
            if unexpected:
                raise SystemExit(f"{package} {features} forces Server libraries: {', '.join(sorted(unexpected))}")
            check_acp(f"{package} {features}", graph, vendors)
            print(f"PASS {package} {features}: only selected ACP Providers and the shared SDK")

    for options, vendors in (
        ((), ACP_VENDORS),
        (("--no-default-features",), ()),
    ):
        label = " ".join(options) if options else "default"
        server = dependencies("talos-server", *options)
        check_acp(f"talos-server ({label})", server, vendors)
        check_no_retired(f"talos-server ({label})", server)
        unexpected = server & SERVER_LIBRARIES
        if unexpected:
            raise SystemExit(
                f"Talos Server ({label}) must exclude retired control-plane and talos-relay-server: "
                f"{sorted(unexpected)}"
            )
    print("PASS talos-server: bundles default ACP Providers and excludes talos-control-plane, agent-client, talos-relay-server")

    for features in ("", "relay-client"):
        options = ("--no-default-features",) + (() if not features else ("--features", features))
        graph = dependencies("talos-base", *options)
        check_acp(f"talos-base {features or 'no-default'}", graph)
        check_no_retired(f"talos-base {features or 'no-default'}", graph)
        unexpected = graph & SERVER_LIBRARIES
        if unexpected:
            raise SystemExit(f"talos-base {features or 'no-default'} forces Server libraries: {', '.join(sorted(unexpected))}")
        print(f"PASS talos-base {features or 'no-default'}: excludes control plane, agent-client, Relay server and ACP")

    for features in ("server", "server,relay-client"):
        graph = dependencies("talos-base", "--no-default-features", "--features", features)
        check_acp(f"talos-base {features}", graph)
        check_no_retired(f"talos-base {features}", graph)
        actual = graph & SERVER_LIBRARIES
        if actual:
            raise SystemExit(
                f"Server {features}: expected zero SERVER_LIBRARIES, found {sorted(actual)}"
            )
        print(f"PASS Server {features}: single-node without control plane, agent-client, Relay server or ACP")

    for package in ("talos-connections", "talos-connections-bin"):
        graph = dependencies(package)
        check_acp(package, graph)
        check_no_retired(package, graph)
        if graph & SERVER_LIBRARIES != {"talos-relay-server"}:
            raise SystemExit(
                f"{package} must solely host talos-relay-server without control plane: "
                f"{sorted(graph & SERVER_LIBRARIES)}"
            )
        unexpected = graph & CONNECTIONS_FORBIDDEN
        if unexpected:
            raise SystemExit(f"{package} pulls in business/execution crates: {', '.join(sorted(unexpected))}")
        print(f"PASS {package}: solely hosts talos-relay-server without business crates, retired crates or ACP")


if __name__ == "__main__":
    main()
