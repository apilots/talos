import {
  Background,
  Controls,
  Handle,
  MarkerType,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useMemo, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/shared/lib/cn";
import {
  GRAPH_NODE_HEIGHT,
  GRAPH_NODE_WIDTH,
  type PositionedGraphNode,
} from "../swarmGraphLayout";
import type { SwarmMentionEdge } from "../swarmPresentation";

interface SwarmGraphFlowProps {
  nodes: ReadonlyArray<PositionedGraphNode>;
  edges: ReadonlyArray<SwarmMentionEdge>;
  currentMaxSeq: number;
}

type SwarmNodeData = {
  label: string;
  subtitle: string;
  tone: PositionedGraphNode["tone"];
  activityLabel?: string;
  retired?: boolean;
};

type SwarmFlowNodeType = Node<SwarmNodeData, "swarm">;

function borderToneClass(tone: PositionedGraphNode["tone"]): string {
  const map: Record<PositionedGraphNode["tone"], string> = {
    brand: "border-brand",
    success: "border-success",
    warning: "border-warning",
    danger: "border-danger",
    default: "border-border",
  };
  return map[tone];
}

function dotToneClass(tone: PositionedGraphNode["tone"]): string {
  const map: Record<PositionedGraphNode["tone"], string> = {
    brand: "bg-brand",
    success: "bg-success",
    warning: "bg-warning",
    danger: "bg-danger",
    default: "bg-muted",
  };
  return map[tone];
}

function SwarmFlowNode({ id, data }: NodeProps<SwarmFlowNodeType>) {
  return (
    <>
      <Handle type="target" position={Position.Top} className="!pointer-events-none !opacity-0" />
      <Handle type="source" position={Position.Bottom} className="!pointer-events-none !opacity-0" />
      <div
        data-graph-node={id}
        data-retired={data.retired ? "true" : undefined}
        className={cn(
          "flex h-full w-full flex-col justify-center rounded-xl border bg-surface px-2.5 py-1 text-center shadow-sm",
          borderToneClass(data.tone),
          data.retired ? "opacity-55" : "",
        )}
      >
        <div className="flex items-center justify-center gap-1.5">
          <span aria-hidden="true" className={cn("size-1.5 shrink-0 rounded-full", dotToneClass(data.tone))} />
          <span className="truncate font-mono text-[11px] font-medium text-ink">{data.label}</span>
        </div>
        <div className="mt-0.5 flex items-center justify-center gap-1 text-[9px] text-muted">
          <span className="truncate">{data.subtitle}</span>
          {data.activityLabel ? <span className="shrink-0 rounded bg-card px-1 py-0 text-[9px]">{data.activityLabel}</span> : null}
        </div>
      </div>
    </>
  );
}

const nodeTypes = { swarm: SwarmFlowNode };
const fitViewOptions = { padding: 0.18, maxZoom: 1.1 } as const;
const flowVars = {
  "--xy-background-color": "rgb(var(--color-card))",
  "--xy-background-pattern-dots-color": "rgb(var(--color-muted) / 0.22)",
  "--xy-controls-button-background-color": "rgb(var(--color-card))",
  "--xy-controls-button-background-color-hover": "rgb(var(--color-hover))",
  "--xy-controls-button-color": "rgb(var(--color-ink))",
  "--xy-controls-button-border-color": "rgb(var(--color-border))",
} as CSSProperties;

export function SwarmGraphFlow({ nodes, edges, currentMaxSeq }: SwarmGraphFlowProps) {
  const { t } = useTranslation("swarm");

  const flowNodes = useMemo<SwarmFlowNodeType[]>(
    () => nodes.map((node) => ({
      id: node.id,
      type: "swarm",
      width: GRAPH_NODE_WIDTH,
      height: GRAPH_NODE_HEIGHT,
      position: { x: node.x - GRAPH_NODE_WIDTH / 2, y: node.y - GRAPH_NODE_HEIGHT / 2 },
      data: {
        label: node.label,
        subtitle: node.subtitle,
        tone: node.tone,
        retired: node.retired,
        activityLabel: node.activityState ? t(`activity.${node.activityState}`) : undefined,
      },
    })),
    [nodes, t],
  );

  const flowEdges = useMemo<Edge[]>(() => {
    const ids = new Set(nodes.map((node) => node.id));
    return edges
      .filter((edge) => ids.has(edge.from) && ids.has(edge.to))
      .map((edge) => {
        const isAlert =
          edge.latestOutcome === "changesRequested" ||
          edge.latestOutcome === "blocked" ||
          edge.latestOutcome === "failed";
        const isSuccess = edge.latestOutcome === "approved" || edge.latestOutcome === "done";
        const isRecent = currentMaxSeq > 0 && currentMaxSeq - edge.latestSeq <= 2;
        const color = isAlert
          ? "rgb(var(--color-warning))"
          : isSuccess
            ? "rgb(var(--color-success))"
            : "rgb(var(--color-brand))";
        const isDashed = isAlert || Boolean(edge.viaAll);
        return {
          id: `${edge.from}->${edge.to}`,
          source: edge.from,
          target: edge.to,
          type: "default",
          animated: isRecent,
          label: String(edge.count),
          markerEnd: { type: MarkerType.ArrowClosed, color },
          data: { viaAll: Boolean(edge.viaAll) },
          style: {
            stroke: color,
            strokeOpacity: isRecent ? 0.95 : 0.5,
            strokeWidth: Math.min(1.6 + Math.max(0, edge.count - 1) * 0.7, 4.5),
            ...(isDashed ? { strokeDasharray: "5 3" } : {}),
          },
          labelStyle: { fill: "rgb(var(--color-ink))", fontSize: 10, fontWeight: 600 },
          labelBgStyle: { fill: "rgb(var(--color-card))", fillOpacity: 0.9 },
        };
      });
  }, [nodes, edges, currentMaxSeq]);

  return (
    <div className="space-y-2 rounded-xl border border-border bg-card p-3">
      <div className="h-72 w-full overflow-hidden rounded-lg border border-divider" style={flowVars}>
        <ReactFlow
          aria-label={t("graph.title")}
          deleteKeyCode={null}
          edges={flowEdges}
          edgesFocusable={false}
          elementsSelectable={false}
          fitView
          fitViewOptions={fitViewOptions}
          maxZoom={1.5}
          minZoom={0.3}
          nodes={flowNodes}
          nodesConnectable={false}
          nodesFocusable={false}
          nodeTypes={nodeTypes}
          zoomOnDoubleClick={false}
          zoomOnScroll={false}
        >
          <Background gap={18} size={1} />
          <Controls fitViewOptions={fitViewOptions} orientation="horizontal" position="bottom-right" showInteractive={false} />
        </ReactFlow>
      </div>
      <div className="flex flex-wrap items-center gap-3 border-t border-divider pt-2 text-[11px] text-muted">
        <span className="inline-flex items-center gap-1.5"><span className="inline-block h-0.5 w-4 rounded bg-brand" />{t("graph.legendActive")}</span>
        <span className="inline-flex items-center gap-1.5"><span className="inline-block h-0.5 w-4 rounded bg-success" />{t("graph.legendSuccess")}</span>
        <span className="inline-flex items-center gap-1.5"><span className="inline-block h-0.5 w-4 border-t-2 border-dashed border-warning" />{t("graph.legendAlert")}</span>
        <span className="inline-flex items-center gap-1.5"><span className="inline-block h-0.5 w-4 border-t-2 border-dashed border-brand/70" />{t("graph.legendViaAll")}</span>
      </div>
    </div>
  );
}
