import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import type { AppProtocol } from "@talos/sdk-core";
import {
  Background, Controls, Handle, MarkerType, Position, ReactFlow, useNodesState,
  type Edge, type Node, type NodeProps,
} from "@xyflow/react";
import { Laptop, Layers } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { computerPlatform, computerStatus } from "../computer-model";
import type { ConnectionsHubHealth } from "./connections-hub-health";
import "@xyflow/react/dist/style.css";

interface ComputerGraphProps {
  personal: AppProtocol.NodeInfo[];
  localId?: string;
  localRuntime?: TalosRuntimeState;
  selectedId?: string;
  connectionsHubSelected: boolean;
  connectionsHub?: string;
  connectionsHubStatus: ConnectionsHubHealth["status"];
  directoryAvailable: boolean;
  onInspect: (id: string) => void;
  onInspectConnectionsHub: () => void;
}

type CardData = {
  name: string;
  subtitle: string;
  label: string;
  selected: boolean;
  inspect: () => void;
  status: string;
  ready: boolean;
} & (
  { kind: "control"; narrow: boolean; offline: boolean }
  | { kind: "personal"; port: Position }
);
type TopologyNode =
  | Node<CardData, "card">
  | Node<{ title: string }, "heading">;

function TopologyCard({ data }: NodeProps<Node<CardData, "card">>) {
  const Icon = data.kind === "control" ? Layers : Laptop;
  return (
    <>
      {data.kind === "control" ? (
        <Handle id="personal" type="source" position={data.narrow ? Position.Bottom : Position.Left} />
      ) : <Handle type="target" position={data.port} />}
      <button type="button" className={`cmp-node ${data.kind === "control" ? "cmp-plane" : "cmp-device"}`}
        aria-label={data.label} aria-description={data.status} aria-pressed={data.selected} onClick={data.inspect}>
        <span className="cmp-node-icon"><Icon size={18} aria-hidden="true" /></span>
        <span className="cmp-node-copy">
          <strong title={data.name}>{data.name}</strong>
          <small title={data.subtitle}>{data.subtitle}</small>
        </span>
        <span className="cmp-node-status" title={data.status}>
          <i className={`cmp-dot ${data.ready ? "is-online" : data.kind === "control" && data.offline ? "is-offline" : ""}`} aria-hidden="true" />
          {data.status}
        </span>
      </button>
    </>
  );
}

function TopologyGroup({ data }: NodeProps<Node<{ title: string }, "heading">>) {
  return <div className="cmp-graph-group"><h3>{data.title}</h3></div>;
}

function topologyLayout(narrow: boolean) {
  return {
    width: narrow ? 178 : 218,
    control: { x: narrow ? 0 : 340, y: narrow ? 0 : 34 },
    personalX: 0,
    headingY: narrow ? 121 : 0,
    computerY: narrow ? 155 : 34,
    rowGap: 116,
  };
}

const nodeTypes = { card: TopologyCard, heading: TopologyGroup };
const hubId = "connections-hub";
const fitOptions = { padding: "20px", maxZoom: 1 } as const;

export function ComputerGraph({
  personal, localId, localRuntime, selectedId, connectionsHubSelected,
  connectionsHub, connectionsHubStatus, directoryAvailable, onInspect, onInspectConnectionsHub,
}: ComputerGraphProps) {
  const { t } = useTranslation("computers");
  const root = useRef<HTMLDivElement>(null);
  const [narrow, setNarrow] = useState(() => window.innerWidth < 660);
  useEffect(() => {
    if (!root.current) return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry.contentRect.width) setNarrow(entry.contentRect.width < 660);
    });
    observer.observe(root.current);
    return () => observer.disconnect();
  }, []);
  return <div className="cmp-topology" ref={root} role="region" aria-label={t("topologyTitle")}
    style={{ height: Math.min(560, 320 + Math.max(0, personal.length - 1) * 68 + (narrow ? 60 : 0)) }}>
    <TopologyCanvas key={narrow ? "narrow" : "wide"} {...{
      personal, localId, localRuntime, selectedId, connectionsHubSelected,
      connectionsHub, connectionsHubStatus, directoryAvailable, onInspect, onInspectConnectionsHub, narrow,
    }} />
  </div>;
}

function TopologyCanvas({
  personal, localId, localRuntime, selectedId, connectionsHubSelected,
  connectionsHub, connectionsHubStatus, directoryAvailable, onInspect, onInspectConnectionsHub, narrow,
}: ComputerGraphProps & { narrow: boolean }) {
  const { t } = useTranslation("computers");
  const [nodes, setNodes, onNodesChange] = useNodesState<TopologyNode>([]);
  const { nodes: incoming, edges, rowCount } = useMemo(() => {
    const layout = topologyLayout(narrow);
    const { width } = layout;
    const height = 88;
    const rowCount = personal.length;
    const hubName = t("connectionsHub");
    const nodes: TopologyNode[] = [{
      id: hubId,
      type: "card",
      width,
      height,
      position: layout.control,
      data: {
        kind: "control", narrow, name: hubName, subtitle: connectionsHub ?? "—",
        label: t("inspectService", { name: hubName }),
        selected: connectionsHubSelected, inspect: onInspectConnectionsHub,
        status: t(connectionsHubStatus), ready: connectionsHubStatus === "online", offline: connectionsHubStatus === "offline",
      },
    }];
    const edges: Edge[] = [];
    nodes.push({
      id: "group:personal", type: "heading", width, height: 24,
      position: { x: layout.personalX, y: layout.headingY }, draggable: false,
      data: { title: t("personalComputers") },
    });
    personal.forEach((node, index) => {
      const id = `computer:${node.nodeId}`;
      const status = computerStatus(node, node.nodeId === localId, localRuntime);
      const port = narrow ? Position.Top : Position.Right;
      nodes.push({
        id, type: "card", width, height, targetPosition: port,
        position: { x: layout.personalX, y: layout.computerY + index * layout.rowGap },
        data: {
          kind: "personal", name: node.displayName, subtitle: computerPlatform(node) ?? t("systemNotReported"),
          label: t("inspectComputer", { name: node.displayName }), selected: selectedId === node.nodeId,
          inspect: () => onInspect(node.nodeId),
          port,
          status: `${t(status.label)}${status.remoteDisabled ? ` · ${t("remoteDisabled")}` : ""}`, ready: status.ready,
        },
      });
      const linked = directoryAvailable && status.ready;
      const marker = { type: MarkerType.ArrowClosed, color: linked ? "var(--cmp-edge)" : "var(--cmp-edge-muted)" };
      edges.push({
        id, source: hubId, sourceHandle: "personal", target: id, type: "default",
        className: linked ? "cmp-execution-edge" : "cmp-execution-edge is-offline",
        markerStart: marker, markerEnd: marker,
      });
    });
    return { nodes, edges, rowCount };
  }, [personal, localId, localRuntime, selectedId, connectionsHubSelected,
    connectionsHub, connectionsHubStatus, directoryAvailable, onInspect, onInspectConnectionsHub, narrow, t]);
  useEffect(() => {
    setNodes((previous) => {
      const byId = new Map(previous.map((node) => [node.id, node]));
      return incoming.map((node) => {
        const existing = byId.get(node.id);
        if (existing?.type === "card" && node.type === "card" && existing.data.kind !== node.data.kind) {
          return node;
        }
        return existing ? { ...existing, ...node, position: existing.position } : node;
      });
    });
  }, [incoming, setNodes]);
  return (
    <>
      <ReactFlow nodes={nodes} edges={edges} nodeTypes={nodeTypes}
        onNodesChange={onNodesChange}
        fitView fitViewOptions={fitOptions} minZoom={0.25} maxZoom={1.5}
        nodesConnectable={false} elementsSelectable={false} nodesFocusable={false} edgesFocusable={false}
        nodeDragThreshold={5} deleteKeyCode={null} zoomOnScroll={false} zoomOnDoubleClick={false}
        ariaLabelConfig={{
          "controls.ariaLabel": t("graphControls"),
          "controls.zoomIn.ariaLabel": t("graphZoomIn"),
          "controls.zoomOut.ariaLabel": t("graphZoomOut"),
          "controls.fitView.ariaLabel": t("graphFit"),
        }}>
        <Background gap={18} size={1} />
        <Controls showInteractive={false} position="bottom-right" orientation="horizontal" fitViewOptions={fitOptions} />
      </ReactFlow>
      {!rowCount ? <p className="cmp-empty">{t("graphEmpty")}</p> : null}
    </>
  );
}
