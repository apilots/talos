import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import type { AppProtocol } from "@talos/sdk-core";
import {
  Background, Controls, Handle, MarkerType, Position, ReactFlow, useNodesState,
  type Edge, type Node, type NodeProps,
} from "@xyflow/react";
import { Cloud, Laptop, Layers } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { computerPlatform, computerStatus } from "../computer-model";
import type { ControlPlaneHealth } from "./control-plane-health";
import "@xyflow/react/dist/style.css";

interface ComputerGraphProps {
  personal: AppProtocol.NodeInfo[];
  cloud: AppProtocol.NodeInfo[];
  localId?: string;
  localRuntime?: TalosRuntimeState;
  selectedId?: string;
  controlPlaneSelected: boolean;
  controlPlane?: string;
  controlPlaneStatus: ControlPlaneHealth["status"];
  directoryAvailable: boolean;
  onInspect: (id: string) => void;
  onInspectControlPlane: () => void;
}

type WorkerGroup = "personal" | "cloud";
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
  | { kind: WorkerGroup; port: Position }
);
type TopologyNode =
  | Node<CardData, "card">
  | Node<{ title: string }, "heading">;

function TopologyCard({ data }: NodeProps<Node<CardData, "card">>) {
  const Icon = data.kind === "control" ? Layers : data.kind === "cloud" ? Cloud : Laptop;
  return (
    <>
      {data.kind === "control" ? (
        <>
          <Handle id="personal" type="source" position={data.narrow ? Position.Bottom : Position.Left}
            style={data.narrow ? { left: "35%" } : undefined} />
          <Handle id="cloud" type="source" position={data.narrow ? Position.Bottom : Position.Right}
            style={data.narrow ? { left: "65%" } : undefined} />
        </>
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
    control: { x: narrow ? 109 : 305, y: narrow ? 0 : 94 },
    columns: { personal: 0, cloud: narrow ? 218 : 610 },
    headingY: narrow ? 121 : 0,
    workerY: narrow ? 155 : 34,
    rowGap: 116,
  };
}

const nodeTypes = { card: TopologyCard, heading: TopologyGroup };
const controlId = "control-plane";
const fitOptions = { padding: "20px", maxZoom: 1 } as const;

export function ComputerGraph({
  personal, cloud, localId, localRuntime, selectedId, controlPlaneSelected,
  controlPlane, controlPlaneStatus, directoryAvailable, onInspect, onInspectControlPlane,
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
    style={{ height: Math.min(560, 320 + Math.max(0, Math.max(personal.length, cloud.length) - 1) * 68 + (narrow ? 60 : 0)) }}>
    <TopologyCanvas key={narrow ? "narrow" : "wide"} {...{
      personal, cloud, localId, localRuntime, selectedId, controlPlaneSelected,
      controlPlane, controlPlaneStatus, directoryAvailable, onInspect, onInspectControlPlane, narrow,
    }} />
  </div>;
}

function TopologyCanvas({
  personal, cloud, localId, localRuntime, selectedId, controlPlaneSelected,
  controlPlane, controlPlaneStatus, directoryAvailable, onInspect, onInspectControlPlane, narrow,
}: ComputerGraphProps & { narrow: boolean }) {
  const { t } = useTranslation("computers");
  const [nodes, setNodes, onNodesChange] = useNodesState<TopologyNode>([]);
  const { nodes: incoming, edges, rowCount } = useMemo(() => {
    const layout = topologyLayout(narrow);
    const { width } = layout;
    const height = 88;
    const rowCount = Math.max(personal.length, cloud.length);
    const nodes: TopologyNode[] = [{
      id: controlId,
      type: "card",
      width,
      height,
      position: layout.control,
      data: {
        kind: "control", narrow, name: "Talos Control Plane", subtitle: controlPlane ?? "—",
        label: t("inspectService", { name: "Talos Control Plane" }),
        selected: controlPlaneSelected, inspect: onInspectControlPlane,
        status: t(controlPlaneStatus), ready: controlPlaneStatus === "online", offline: controlPlaneStatus === "offline",
      },
    }];
    const edges: Edge[] = [];
    const groups = [{ kind: "personal", workers: personal }, { kind: "cloud", workers: cloud }] as const;
    for (const { kind, workers } of groups) {
      const x = layout.columns[kind];
      const headingId = `group:${kind}`;
      nodes.push({
        id: headingId, type: "heading", width, height: 24,
        position: { x, y: layout.headingY }, draggable: false,
        data: {
          title: t(kind === "personal" ? "personalComputers" : "cloudWorkers"),
        },
      });
      workers.forEach((node, index) => {
        const id = `worker:${node.nodeId}`;
        const status = computerStatus(node, node.nodeId === localId, localRuntime);
        const port = narrow ? Position.Top : kind === "personal" ? Position.Right : Position.Left;
        nodes.push({
          id, type: "card", width, height, targetPosition: port,
          position: { x, y: layout.workerY + index * layout.rowGap },
          data: {
            kind, name: node.displayName, subtitle: computerPlatform(node) ?? t("systemNotReported"),
            label: t("inspectComputer", { name: node.displayName }), selected: selectedId === node.nodeId,
            inspect: () => onInspect(node.nodeId),
            port,
            status: `${t(status.label)}${status.remoteDisabled ? ` · ${t("remoteDisabled")}` : ""}`, ready: status.ready,
          },
        });
        const routeKnown = directoryAvailable || node.managedWorkerPhase != null;
        const linked = routeKnown && status.ready;
        const marker = { type: MarkerType.ArrowClosed, color: linked ? "var(--cmp-edge)" : "var(--cmp-edge-muted)" };
        edges.push({
          id, source: controlId, sourceHandle: kind, target: id, type: "default",
          className: linked ? "cmp-execution-edge" : "cmp-execution-edge is-offline",
          markerStart: marker, markerEnd: marker,
        });
      });
    }
    return { nodes, edges, rowCount };
  }, [personal, cloud, localId, localRuntime, selectedId, controlPlaneSelected,
    controlPlane, controlPlaneStatus, directoryAvailable, onInspect, onInspectControlPlane, narrow, t]);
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
