import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import type { AppProtocol } from "@talos/sdk-core";

/** Local process readiness is independent of Server registration and access policy. */
export function computerStatus(
  node: AppProtocol.NodeInfo,
  local = false,
  runtime?: TalosRuntimeState,
) {
  if (local) {
    const ready = runtime ? runtime.kind === "ready" : node.available;
    return {
      label: runtime ? `localRuntime.${runtime.kind}` as const : ready ? "online" as const : "offline" as const,
      ready,
      remoteDisabled: node.status === "disabled",
    };
  }
  return {
    label: node.managedWorkerPhase && node.managedWorkerPhase !== "ready"
      ? `talo.phase.${node.managedWorkerPhase}` as const
      : node.status === "disabled" ? "remoteDisabled" as const
        : node.available ? "online" as const : "offline" as const,
    ready: node.available,
    remoteDisabled: false,
  };
}

export function computerPlatform(node: AppProtocol.NodeInfo) {
  const names = { macOs: "macOS", linux: "Linux" };
  return (
    node.systemInfo?.osVersion ??
    (node.systemInfo ? names[node.systemInfo.os] : undefined)
  );
}

/** Local observations own process readiness and hardware; directory reads own registration. */
export function mergeLocalComputer(
  local: AppProtocol.NodeInfo,
  directory?: AppProtocol.NodeInfo,
): AppProtocol.NodeInfo {
  return {
    ...local,
    ...directory,
    available: local.available,
    systemInfo: local.systemInfo ?? directory?.systemInfo ?? null,
  };
}
