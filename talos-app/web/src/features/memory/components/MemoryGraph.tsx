import { useMemo } from "react";
import { forceCollide, forceLink, forceManyBody, forceSimulation, forceX, forceY, type SimulationNodeDatum } from "d3-force";
import type { MemoryKind, MemorySearchHit } from "@talos/sdk-browser";

type Node = SimulationNodeDatum & { item: MemorySearchHit };
type Link = { source: Node; target: Node; sameSession: boolean };

function layout(items: MemorySearchHit[]) {
  const nodes: Node[] = items.map((item) => ({ item }));
  const links: Link[] = [];
  const sessions = new Map<string, Node>();
  const kinds = new Map<MemoryKind, Node>();
  for (const target of nodes) {
    const { kind, source: { sessionId } } = target.item;
    const anchor = sessionId && sessions.get(sessionId);
    if (anchor) links.push({ source: anchor, target, sameSession: true });
    else if (sessionId) sessions.set(sessionId, target);
    const previous = kinds.get(kind);
    if (previous && sessionId && previous.item.source.sessionId !== sessionId) {
      links.push({ source: previous, target, sameSession: false });
    }
    if (sessionId) kinds.set(kind, target);
  }
  forceSimulation(nodes)
    .force("charge", forceManyBody().strength(-100))
    .force("x", forceX().strength(0.045))
    .force("y", forceY().strength(0.1))
    .force("avoid", forceCollide(19))
    .force("link", forceLink<Node, Link>(links).distance((edge) => edge.sameSession ? 48 : 180)
      .strength((edge) => edge.sameSession ? 0.95 : 0.05))
    .stop().tick(100);
  return { nodes, links };
}

export default function MemoryGraph({ items, colors, selected, select, zoom }: {
  items: MemorySearchHit[];
  colors: Record<MemoryKind, string>;
  selected: MemorySearchHit;
  select: (id: string) => void;
  zoom: number;
}) {
  const { nodes, links } = useMemo(() => layout(items), [items]);
  const width = Math.max(245, ...nodes.map(({ x }) => Math.abs(x!) + 25)) / zoom;
  const height = Math.max(160, ...nodes.map(({ y }) => Math.abs(y!) + 25)) / zoom;
  const center = nodes.find((node) => node.item === selected)!;
  const shift = Math.max(0, 1 - 1 / zoom);
  return (
    <svg className="h-full w-full" viewBox={`${center.x! * shift - width} ${center.y! * shift - height} ${2 * width} ${2 * height}`}>
      {links.map(({ source, target, sameSession }) => (
        <line key={`${target.item.memoryId}-${sameSession}`} x1={source.x} x2={target.x} y1={source.y} y2={target.y}
          stroke="currentColor" opacity={sameSession ? 0.55 : 0.25} strokeDasharray={sameSession ? undefined : "4 5"} />
      ))}
      {nodes.map(({ item, x, y }) => {
        const active = item === selected;
        const radius = { high: 10, normal: 7, low: 5 }[item.importance];
        return (
          <g key={item.memoryId} transform={`translate(${x} ${y})`} className="cursor-pointer"
            role="button" tabIndex={0} aria-label={item.title} aria-pressed={active}
            onClick={() => select(item.memoryId)} onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") { event.preventDefault(); select(item.memoryId); }
            }}>
            <title>{item.title}</title>
            <circle r={radius + 8} fill={colors[item.kind]} fillOpacity={active ? 0.22 : 0.08}
              stroke={active ? colors[item.kind] : "none"} />
            <circle r={radius} fill={colors[item.kind]} />
          </g>
        );
      })}
    </svg>
  );
}
