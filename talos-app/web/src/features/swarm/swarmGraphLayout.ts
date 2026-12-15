import type { AppProtocol } from "@talos/sdk-browser";
import { memberActivityTone, type SwarmMentionEdge } from "./swarmPresentation";

export type GraphViewMode = "hive" | "mentions";

export interface PositionedGraphNode {
  id: string;
  label: string;
  subtitle: string;
  x: number;
  y: number;
  tone: "brand" | "success" | "warning" | "danger" | "default";
}

export interface GraphLayoutResult {
  nodes: PositionedGraphNode[];
  width: number;
  height: number;
}

export interface CurvedEdgeGeometry {
  path: string;
  labelX: number;
  labelY: number;
}

export const GRAPH_NODE_WIDTH = 126;
export const GRAPH_NODE_HEIGHT = 42;

function roleSortOrder(role: AppProtocol.SwarmMemberRole): number {
  switch (role) {
    case "worker":
      return 0;
    case "integrator":
      return 1;
    case "verifier":
      return 2;
  }
}

export function layoutHiveGraph(
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>,
  coordinatorLabel: string,
  roleLabel: (role: AppProtocol.SwarmMemberRole) => string,
): GraphLayoutResult {
  const activeMembers = [...members]
    .filter((member) => member.activityState !== "removed")
    .sort((a, b) => roleSortOrder(a.role) - roleSortOrder(b.role) || a.memberName.localeCompare(b.memberName));

  const ringCount = activeMembers.length <= 6 ? 1 : 1 + Math.ceil((activeMembers.length - 6) / 12);
  const maxRx = ringCount === 1 ? 195 : 195 + (ringCount - 1) * 145;
  const maxRy = ringCount === 1 ? 135 : 135 + (ringCount - 1) * 105;
  const width = Math.max(640, Math.ceil(maxRx * 2 + GRAPH_NODE_WIDTH + 80));
  const height = Math.max(400, Math.ceil(maxRy * 2 + GRAPH_NODE_HEIGHT + 80));
  const cx = Math.round(width / 2);
  const cy = Math.round(height / 2);

  const nodes: PositionedGraphNode[] = [
    {
      id: "coordinator",
      label: "@coordinator",
      subtitle: coordinatorLabel,
      x: cx,
      y: cy,
      tone: "brand",
    },
  ];

  let offset = 0;
  let ringIndex = 0;
  while (offset < activeMembers.length) {
    const capacity = ringIndex === 0 ? 6 : 12;
    const slice = activeMembers.slice(offset, offset + capacity);
    const rx = 195 + ringIndex * 145;
    const ry = 135 + ringIndex * 105;
    const angleOffset = ringIndex % 2 === 0 ? -Math.PI / 2 : -Math.PI / 2 + Math.PI / capacity;

    slice.forEach((member, index) => {
      const step = (2 * Math.PI) / Math.max(slice.length, 1);
      const angle = angleOffset + step * index;
      nodes.push({
        id: member.memberName,
        label: `@${member.memberName}`,
        subtitle: roleLabel(member.role),
        x: Math.round(cx + Math.cos(angle) * rx),
        y: Math.round(cy + Math.sin(angle) * ry),
        tone: memberActivityTone(member.activityState),
      });
    });

    offset += capacity;
    ringIndex += 1;
  }

  return { nodes, width, height };
}

export interface MentionsLayoutOptions {
  hideInactive?: boolean;
}

export function layoutMentionsGraph(
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>,
  edges: ReadonlyArray<SwarmMentionEdge>,
  coordinatorLabel: string,
  roleLabel: (role: AppProtocol.SwarmMemberRole) => string,
  options?: MentionsLayoutOptions,
): GraphLayoutResult {
  const memberMap = new Map(members.map((member) => [member.memberName, member]));
  const hideInactive = Boolean(options?.hideInactive);
  const connectedIds = new Set<string>();
  for (const edge of edges) {
    connectedIds.add(edge.from);
    connectedIds.add(edge.to);
  }
  const orderedIds: string[] = ["coordinator"];
  const seen = new Set<string>(["coordinator"]);

  for (const member of members) {
    if (member.activityState === "removed") continue;
    if (hideInactive && member.activityState === "waiting" && !connectedIds.has(member.memberName)) {
      continue;
    }
    if (!seen.has(member.memberName)) {
      seen.add(member.memberName);
      orderedIds.push(member.memberName);
    }
  }
  for (const edge of edges) {
    for (const participant of [edge.from, edge.to]) {
      const member = memberMap.get(participant);
      if (hideInactive && member?.activityState === "removed") continue;
      if (!seen.has(participant)) {
        seen.add(participant);
        orderedIds.push(participant);
      }
    }
  }

  const count = orderedIds.length;
  const rx = Math.max(215, count * 30);
  const ry = Math.max(145, count * 21);
  const width = Math.max(640, Math.ceil(rx * 2 + GRAPH_NODE_WIDTH + 90));
  const height = Math.max(400, Math.ceil(ry * 2 + GRAPH_NODE_HEIGHT + 90));
  const cx = Math.round(width / 2);
  const cy = Math.round(height / 2);

  const nodes: PositionedGraphNode[] = orderedIds.map((id, index) => {
    const angle = -Math.PI / 2 + ((2 * Math.PI) / Math.max(count, 1)) * index;
    const member = memberMap.get(id);
    const tone: PositionedGraphNode["tone"] =
      id === "coordinator"
        ? "brand"
        : member
          ? memberActivityTone(member.activityState)
          : "default";
    const subtitle =
      id === "coordinator"
        ? coordinatorLabel
        : member
          ? roleLabel(member.role)
          : id === "all"
            ? "@all"
            : id;

    return {
      id,
      label: `@${id}`,
      subtitle,
      x: Math.round(cx + Math.cos(angle) * rx),
      y: Math.round(cy + Math.sin(angle) * ry),
      tone,
    };
  });

  return { nodes, width, height };
}

function clipToNodeBorder(
  cx: number,
  cy: number,
  ux: number,
  uy: number,
  padding: number,
): { x: number; y: number } {
  const halfW = GRAPH_NODE_WIDTH / 2 + padding;
  const halfH = GRAPH_NODE_HEIGHT / 2 + padding;
  const tx = Math.abs(ux) > 1e-6 ? halfW / Math.abs(ux) : Number.POSITIVE_INFINITY;
  const ty = Math.abs(uy) > 1e-6 ? halfH / Math.abs(uy) : Number.POSITIVE_INFINITY;
  const t = Math.min(tx, ty);
  return { x: cx + ux * t, y: cy + uy * t };
}

export function buildCurvedEdgeGeometry(
  from: { x: number; y: number },
  to: { x: number; y: number },
  hasReverse: boolean,
): CurvedEdgeGeometry {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const dist = Math.hypot(dx, dy);
  if (dist < 1) {
    const topY = from.y - GRAPH_NODE_HEIGHT / 2 - 4;
    return {
      path: `M ${from.x - 16} ${topY} C ${from.x - 28} ${topY - 34}, ${from.x + 28} ${topY - 34}, ${from.x + 16} ${topY}`,
      labelX: from.x,
      labelY: topY - 30,
    };
  }

  const ux = dx / dist;
  const uy = dy / dist;
  const nx = -uy;
  const ny = ux;
  const start = clipToNodeBorder(from.x, from.y, ux, uy, 2);
  const end = clipToNodeBorder(to.x, to.y, -ux, -uy, 6);
  const curveOffset = hasReverse ? 28 : 16;
  const ctrlX = (start.x + end.x) / 2 + nx * curveOffset;
  const ctrlY = (start.y + end.y) / 2 + ny * curveOffset;

  return {
    path: `M ${start.x.toFixed(1)} ${start.y.toFixed(1)} Q ${ctrlX.toFixed(1)} ${ctrlY.toFixed(1)} ${end.x.toFixed(1)} ${end.y.toFixed(1)}`,
    labelX: Math.round(0.25 * start.x + 0.5 * ctrlX + 0.25 * end.x),
    labelY: Math.round(0.25 * start.y + 0.5 * ctrlY + 0.25 * end.y),
  };
}

export function filterPostsUpToSeq(
  posts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
  maxSeq: number | null,
): AppProtocol.SwarmBoardPost[] {
  if (maxSeq == null) return [...posts];
  return posts.filter((post) => post.seq <= maxSeq);
}
