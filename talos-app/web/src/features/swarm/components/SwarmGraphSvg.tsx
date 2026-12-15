import { useTranslation } from "react-i18next";
import {
  buildCurvedEdgeGeometry,
  GRAPH_NODE_HEIGHT,
  GRAPH_NODE_WIDTH,
  type PositionedGraphNode,
} from "../swarmGraphLayout";
import type { SwarmMentionEdge } from "../swarmPresentation";

interface SwarmGraphSvgProps {
  nodes: ReadonlyArray<PositionedGraphNode>;
  edges: ReadonlyArray<SwarmMentionEdge>;
  width: number;
  height: number;
  currentMaxSeq: number;
}

function strokeForTone(tone: PositionedGraphNode["tone"]) {
  switch (tone) {
    case "brand":
      return "stroke-brand";
    case "success":
      return "stroke-success";
    case "warning":
      return "stroke-warning";
    case "danger":
      return "stroke-danger";
    case "default":
      return "stroke-border";
  }
}

export function SwarmGraphSvg({
  nodes,
  edges,
  width,
  height,
  currentMaxSeq,
}: SwarmGraphSvgProps) {
  const { t } = useTranslation("swarm");
  const nodeMap = new Map(nodes.map((node) => [node.id, node]));
  const edgeKeys = new Set(edges.map((edge) => `${edge.from}->${edge.to}`));

  return (
    <div className="space-y-2 rounded-xl border border-border bg-card p-3">
      <div className="overflow-x-auto">
        <svg
          role="img"
          aria-label={t("graph.title")}
          viewBox={`0 0 ${width} ${height}`}
          className="h-72 w-full min-w-[360px]"
        >
          <defs>
            <marker id="swarm-arrow-default" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
              <path d="M 0 1 L 10 5 L 0 9 z" className="fill-brand/70" />
            </marker>
            <marker id="swarm-arrow-success" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
              <path d="M 0 1 L 10 5 L 0 9 z" className="fill-success" />
            </marker>
            <marker id="swarm-arrow-alert" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
              <path d="M 0 1 L 10 5 L 0 9 z" className="fill-warning" />
            </marker>
          </defs>

          {edges.map((edge) => {
            const from = nodeMap.get(edge.from);
            const to = nodeMap.get(edge.to);
            if (!from || !to) return null;
            const hasReverse = edgeKeys.has(`${edge.to}->${edge.from}`);
            const geometry = buildCurvedEdgeGeometry(from, to, hasReverse);
            const isAlert =
              edge.latestOutcome === "changesRequested" ||
              edge.latestOutcome === "blocked" ||
              edge.latestOutcome === "failed";
            const isSuccess = edge.latestOutcome === "approved" || edge.latestOutcome === "done";
            const isRecent = currentMaxSeq > 0 && currentMaxSeq - edge.latestSeq <= 2;
            const markerId = isAlert ? "swarm-arrow-alert" : isSuccess ? "swarm-arrow-success" : "swarm-arrow-default";
            const strokeClass = isAlert ? "stroke-warning" : isSuccess ? "stroke-success" : "stroke-brand";
            const isDashed = isAlert || Boolean(edge.viaAll);

            return (
              <g
                key={`${edge.from}->${edge.to}`}
                data-graph-edge={`${edge.from}->${edge.to}`}
                data-via-all={edge.viaAll ? "true" : undefined}
              >
                <path
                  d={geometry.path}
                  fill="none"
                  className={strokeClass}
                  strokeOpacity={isRecent ? 0.95 : 0.45}
                  strokeWidth={Math.min(1.6 + Math.max(0, edge.count - 1) * 0.7, 5)}
                  strokeDasharray={isDashed ? "5 3" : undefined}
                  markerEnd={`url(#${markerId})`}
                />
                <circle cx={geometry.labelX} cy={geometry.labelY} r={8.5} className="fill-card stroke-divider" strokeWidth={1} />
                <text x={geometry.labelX} y={geometry.labelY + 3} textAnchor="middle" className="fill-ink font-mono text-[9px]">
                  {edge.count}
                </text>
              </g>
            );
          })}

          {nodes.map((node) => (
            <g key={node.id} data-graph-node={node.id} transform={`translate(${node.x}, ${node.y})`}>
              <rect
                x={-GRAPH_NODE_WIDTH / 2}
                y={-GRAPH_NODE_HEIGHT / 2}
                width={GRAPH_NODE_WIDTH}
                height={GRAPH_NODE_HEIGHT}
                rx={12}
                className={`fill-surface ${strokeForTone(node.tone)}`}
                strokeWidth={1.75}
              />
              <text y={-3} textAnchor="middle" className="fill-ink font-mono text-[11px] font-medium">
                {node.label.length > 15 ? `${node.label.slice(0, 14)}…` : node.label}
              </text>
              <text y={12} textAnchor="middle" className="fill-muted text-[9px]">
                {node.subtitle}
              </text>
            </g>
          ))}
        </svg>
      </div>

      <div className="flex flex-wrap items-center gap-3 border-t border-divider pt-2 text-[11px] text-muted">
        <span className="inline-flex items-center gap-1.5">
          <span className="inline-block h-0.5 w-4 rounded bg-brand" />{t("graph.legendActive")}
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span className="inline-block h-0.5 w-4 rounded bg-success" />{t("graph.legendSuccess")}
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span className="inline-block h-0.5 w-4 border-t-2 border-dashed border-warning" />{t("graph.legendAlert")}
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span className="inline-block h-0.5 w-4 border-t-2 border-dashed border-brand/70" />{t("graph.legendViaAll")}
        </span>
      </div>
    </div>
  );
}
