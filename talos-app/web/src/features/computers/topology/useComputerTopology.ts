import type { AppProtocol } from "@talos/sdk-core";
import { useAppStore } from "@/shared/store/app-store";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { resolveServerBaseUrl } from "@/shared/api/server-base-url";
import { useComputer, useComputerList, useComputers } from "../hooks";
import { mergeLocalComputer } from "../computer-model";
import { useManagedWorkerStatus } from "../talo-lifecycle";
import { useControlPlaneHealth } from "./control-plane-health";

export function useComputerTopology(search: string) {
  const computers = useComputers();
  const query = search.trim();
  const list = useComputerList(query);
  const { status: managedStatus } = useManagedWorkerStatus();
  const managedId = managedStatus.isEnabled && managedStatus.data?.enabled && !managedStatus.error
    ? managedStatus.data.instance?.nodeId
    : undefined;
  const managed = useComputer(managedId);
  const connection = useAppStore((state) => state.connection);
  const controlPlane = connection.controlPlaneEndpoint?.trim()
    || (getDesktopBridge() ? undefined : resolveServerBaseUrl());
  const controlPlaneHealth = useControlPlaneHealth(controlPlane);
  const directoryNodes = list.data?.pages.flatMap((page) => page.data) ?? [];
  const localObservation = computers.localNode;
  const directoryLocal = directoryNodes.find((node) => node.nodeId === localObservation?.nodeId);
  const localNode = localObservation ? mergeLocalComputer(localObservation, directoryLocal) : undefined;
  const matchesSearch = (name: string) => name.toLocaleLowerCase().includes(query.toLocaleLowerCase());
  const managedNode = managedId ? managed.data : undefined;
  const managedMatches = managedNode && matchesSearch(managedNode.displayName);
  const nodes = [
    ...(localNode && matchesSearch(localNode.displayName) ? [localNode] : []),
    ...directoryNodes.filter((node) => node.nodeId !== localNode?.nodeId),
    ...(managedMatches ? [managedNode] : []),
  ];
  const isCloud = (nodeId: string) => nodeId === managedId || nodeId === computers.serverWorkerId;
  const accountTotal = computers.list.data && !computers.list.error
    ? computers.total + Number(Boolean(managedNode))
    : undefined;
  const directoryTotal = list.data && !list.error ? list.data.pages[0]?.total : undefined;
  const matchedTotal = directoryTotal === undefined ? undefined : directoryTotal + Number(Boolean(managedMatches));
  return {
    computers, query, list, managedStatus, managedId, managed, managedNode,
    controlPlane, controlPlaneHealth, localNode, directoryNodes, nodes, accountTotal, matchedTotal,
    personal: nodes.filter((node) => !isCloud(node.nodeId)),
    cloud: nodes.filter((node) => isCloud(node.nodeId)),
  };
}

export interface ComputerInspection {
  scope: string;
  target: { kind: "controlPlane" } | { kind: "computer" | "managed"; nodeId: string };
}

export function inspectedComputerId(
  inspection: ComputerInspection | undefined,
  scope: string,
  nodes: AppProtocol.NodeInfo[],
  localId: string | undefined,
  managedId: string | undefined,
  directoryFailed: boolean,
) {
  const target = inspection?.scope === scope ? inspection.target : undefined;
  if (target?.kind === "controlPlane") return undefined;
  if (target?.kind === "managed" && target.nodeId === managedId) return target.nodeId;
  if (target?.kind === "computer" && (!directoryFailed || nodes.some((node) => node.nodeId === target.nodeId))) {
    return target.nodeId;
  }
  return nodes.find((node) => node.nodeId === localId)?.nodeId ?? nodes[0]?.nodeId;
}
