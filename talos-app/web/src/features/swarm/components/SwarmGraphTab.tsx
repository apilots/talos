import type { AppProtocol } from "@talos/sdk-browser";
import { ArrowRight } from "lucide-react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { buildSwarmMentionEdges, memberActivityTone, postOutcomeTone } from "../swarmPresentation";

interface SwarmGraphTabProps {
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
  posts: ReadonlyArray<AppProtocol.SwarmBoardPost>;
}

interface PositionedNode {
  id: string;
  label: string;
  subtitle: string;
  x: number;
  y: number;
  tone: "brand" | "success" | "warning" | "danger" | "default";
}

export function SwarmGraphTab({ members, posts }: SwarmGraphTabProps) {
  const { t } = useTranslation("swarm");
  const edges = useMemo(() => buildSwarmMentionEdges(posts), [posts]);

  const nodes = useMemo<PositionedNode[]>(() => {
    const result: PositionedNode[] = [
      {
        id: "coordinator",
        label: `@${t("graph.coordinator").toLowerCase()}`,
        subtitle: t("graph.coordinator"),
        x: 240,
        y: 44,
        tone: "brand",
      },
    ];
    const activeMembers = members.filter((member) => member.activityState !== "removed");
    const count = Math.max(activeMembers.length, 1);
    activeMembers.forEach((member, index) => {
      const spread = 420 / (count + 1);
      const rowOffset = member.role === "verifier" ? 185 : member.role === "integrator" ? 205 : 140;
      result.push({
        id: member.memberName,
        label: `@${member.memberName}`,
        subtitle: t(`role.${member.role}`),
        x: Math.round(30 + spread * (index + 1)),
        y: rowOffset,
        tone: memberActivityTone(member.activityState),
      });
    });
    return result;
  }, [members, t]);

  const nodeMap = useMemo(() => new Map(nodes.map((node) => [node.id, node])), [nodes]);

  const strokeForTone = (tone: PositionedNode["tone"]) => {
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
  };

  return (
    <div className="space-y-4 overflow-y-auto p-4 text-xs text-ink">
      <header>
        <h3 className="text-sm font-semibold text-ink">{t("graph.title")}</h3>
        <p className="mt-0.5 text-xs text-muted">{t("graph.subtitle")}</p>
      </header>

      <div className="overflow-x-auto rounded-xl border border-border bg-card p-3">
        <svg
          role="img"
          aria-label={t("graph.title")}
          viewBox="0 0 480 250"
          className="h-56 w-full min-w-[320px]"
        >
          {edges.map((edge) => {
            const from = nodeMap.get(edge.from);
            const to = nodeMap.get(edge.to);
            if (!from || !to) return null;
            const alert = edge.latestOutcome === "changesRequested" || edge.latestOutcome === "blocked";
            return (
              <g key={`${edge.from}->${edge.to}`}>
                <line
                  x1={from.x}
                  y1={from.y}
                  x2={to.x}
                  y2={to.y}
                  className={alert ? "stroke-warning" : "stroke-muted/45"}
                  strokeWidth={Math.min(1.5 + edge.count * 0.5, 4)}
                  strokeDasharray={alert ? "4 3" : undefined}
                />
                <text
                  x={(from.x + to.x) / 2}
                  y={(from.y + to.y) / 2 - 4}
                  textAnchor="middle"
                  className="fill-muted text-[10px]"
                >
                  {edge.count}
                </text>
              </g>
            );
          })}
          {nodes.map((node) => (
            <g key={node.id} transform={`translate(${node.x}, ${node.y})`}>
              <rect
                x={-58}
                y={-20}
                width={116}
                height={40}
                rx={12}
                className={`fill-surface ${strokeForTone(node.tone)}`}
                strokeWidth={1.75}
              />
              <text y={-2} textAnchor="middle" className="fill-ink font-mono text-[11px] font-medium">
                {node.label.length > 14 ? `${node.label.slice(0, 13)}…` : node.label}
              </text>
              <text y={13} textAnchor="middle" className="fill-muted text-[9px]">
                {node.subtitle}
              </text>
            </g>
          ))}
        </svg>
      </div>

      <section className="rounded-xl border border-border bg-card p-3">
        <h4 className="text-[11px] font-medium uppercase tracking-wide text-muted">
          {t("graph.mentionsHeading")}
        </h4>
        {edges.length === 0 ? (
          <p className="mt-2 text-xs text-muted">{t("graph.noMentions")}</p>
        ) : (
          <ul className="mt-2 space-y-1.5">
            {edges.map((edge) => (
              <li
                key={`${edge.from}->${edge.to}`}
                className="flex flex-wrap items-center gap-1.5 rounded-lg bg-surface/70 px-2.5 py-1.5"
              >
                <span className="font-mono font-medium">@{edge.from}</span>
                <ArrowRight aria-hidden="true" className="text-muted" size={12} />
                <span className="font-mono font-medium">@{edge.to}</span>
                <span className="font-mono text-[11px] text-muted tabular-nums">
                  {t("graph.edgeCount", { count: edge.count })}
                </span>
                {edge.latestOutcome ? (
                  <Badge tone={postOutcomeTone(edge.latestOutcome)} className="ml-auto px-1.5 py-0 text-[10px]">
                    {t(`outcome.${edge.latestOutcome}`)}
                  </Badge>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
