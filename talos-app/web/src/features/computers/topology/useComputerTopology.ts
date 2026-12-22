import type { AppProtocol } from "@talos/sdk-core";
import { useAppStore } from "@/shared/store/app-store";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { resolveServerBaseUrl } from "@/shared/api/server-base-url";
import { useComputerList, useComputers } from "../hooks";
import { mergeLocalComputer } from "../computer-model";
import { useControlPlaneHealth } from "./control-plane-health";

export function useComputerTopology(search: string) {
  const computers = useComputers();
  const query = search.trim();
  const list = useComputerList(query);
  const connection = useAppStore((state) => state.connection);
  const controlPlane = connection.controlPlaneEndpoint?.trim()
    || (getDesktopBridge() ? undefined : resolveServerBaseUrl());
  const controlPlaneHealth = useControlPlaneHealth(controlPlane);
  const directoryNodes = list.data?.pages.flatMap((page) => page.data) ?? [];
  const localObservation = computers.localNode;
  const directoryLocal = directoryNodes.find((node) => node.nodeId === localObservation?.nodeId);
  const localNode = localObservation ? mergeLocalComputer(localObservation, directoryLocal) : undefined;
  const matchesSearch = (name: string) => name.toLocaleLowerCase().includes(query.toLocaleLowerCase());
  const nodes = [
    ...(localNode && matchesSearch(localNode.displayName) ? [localNode] : []),
    ...directoryNodes.filter((node) => node.nodeId !== localNode?.nodeId),
  ];
  const isCloud = (nodeId: string) => nodeId === computers.serverWorkerId;
  const accountTotal = computers.list.data && !computers.list.error
    ? computers.total
    : undefined;
  const directoryTotal = list.data && !list.error ? list.data.pages[0]?.total : undefined;
  const matchedTotal = directoryTotal === undefined ? undefined : directoryTotal;
  return {
    computers, query, list,
    controlPlane, controlPlaneHealth, localNode, directoryNodes, nodes, accountTotal, matchedTotal,
    personal: nodes.filter((node) => !isCloud(node.nodeId)),
    cloud: nodes.filter((node) => isCloud(node.nodeId)),
  };
}

export interface ComputerInspection {
  scope: string;
  target: { kind: "controlPlane" } | { kind: "computer"; nodeId: string };
}

export function inspectedComputerId(
  inspection: ComputerInspection | undefined,
  scope: string,
  nodes: AppProtocol.NodeInfo[],
  localId: string | undefined,
  directoryFailed: boolean,
) {
  const target = inspection?.scope === scope ? inspection.target : undefined;
  if (target?.kind === "controlPlane") return undefined;
  if (target?.kind === "computer" && (!directoryFailed || nodes.some((node) => node.nodeId === target.nodeId))) {
    return target.nodeId;
  }
  return nodes.find((node) => node.nodeId === localId)?.nodeId ?? nodes[0]?.nodeId;
}
