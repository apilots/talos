import type { AppProtocol } from "@talos/sdk-browser";
import { ArrowRight } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import {
  filterPostsUpToSeq,
  layoutHiveGraph,
  layoutMentionsGraph,
  type GraphViewMode,
} from "../swarmGraphLayout";
import {
  buildSwarmMentionEdges,
  countAllMentions,
  postOutcomeTone,
} from "../swarmPresentation";
import { SwarmGraphHeader } from "./SwarmGraphHeader";
import { SwarmGraphPlaybackBar, type PlaybackSpeed } from "./SwarmGraphPlaybackBar";
import { SwarmGraphSvg } from "./SwarmGraphSvg";

interface SwarmGraphTabProps {
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
  posts: ReadonlyArray<AppProtocol.SwarmBoardPost>;
}

export function SwarmGraphTab({ members, posts }: SwarmGraphTabProps) {
  const { t } = useTranslation("swarm");
  const [viewMode, setViewMode] = useState<GraphViewMode>("hive");
  const [hideInactive, setHideInactive] = useState(false);
  const [expandAll, setExpandAll] = useState(false);
  const [playbackSeq, setPlaybackSeq] = useState<number | null>(null);
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState<PlaybackSpeed>(1);

  const minSeq = posts[0]?.seq ?? 1;
  const maxSeq = posts.at(-1)?.seq ?? 0;
  const effectiveSeq = playbackSeq == null ? maxSeq : Math.max(minSeq, Math.min(playbackSeq, maxSeq));
  const isLive = playbackSeq == null;

  useEffect(() => {
    if (!playing || maxSeq <= 0) return;
    const intervalMs = Math.round(900 / speed);
    const timer = window.setInterval(() => {
      setPlaybackSeq((prev) => {
        const current = prev == null ? minSeq : prev;
        if (current >= maxSeq) {
          setPlaying(false);
          return null;
        }
        return current + 1;
      });
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [playing, speed, minSeq, maxSeq]);

  const visiblePosts = useMemo(
    () => filterPostsUpToSeq(posts, playbackSeq == null ? null : effectiveSeq),
    [posts, playbackSeq, effectiveSeq],
  );
  const directEdges = useMemo(() => buildSwarmMentionEdges(visiblePosts), [visiblePosts]);
  const allMentionCount = useMemo(() => countAllMentions(visiblePosts), [visiblePosts]);
  const expandTargets = useMemo(() => {
    const connected = new Set<string>();
    for (const edge of directEdges) {
      connected.add(edge.from);
      connected.add(edge.to);
    }
    const memberTargets = members
      .filter(
        (member) =>
          member.activityState !== "removed" &&
          (!hideInactive || member.activityState !== "waiting" || connected.has(member.memberName)),
      )
      .map((member) => member.memberName);
    return ["coordinator", ...memberTargets];
  }, [members, directEdges, hideInactive]);
  const edges = useMemo(
    () =>
      viewMode === "mentions" && expandAll
        ? buildSwarmMentionEdges(visiblePosts, { expandAll: true, allTargets: expandTargets })
        : directEdges,
    [viewMode, expandAll, visiblePosts, expandTargets, directEdges],
  );
  const layout = useMemo(() => {
    const coordinatorLabel = t("graph.coordinator");
    const roleLabel = (role: AppProtocol.SwarmMemberRole) => t(`role.${role}`);
    return viewMode === "hive"
      ? layoutHiveGraph(members, coordinatorLabel, roleLabel)
      : layoutMentionsGraph(members, edges, coordinatorLabel, roleLabel, { hideInactive });
  }, [viewMode, members, edges, hideInactive, t]);

  return (
    <div className="space-y-4 overflow-y-auto p-4 text-xs text-ink">
      <SwarmGraphHeader
        allMentionCount={allMentionCount}
        expandAll={expandAll}
        hideInactive={hideInactive}
        onToggleExpandAll={() => setExpandAll((prev) => !prev)}
        onToggleHideInactive={() => setHideInactive((prev) => !prev)}
        onViewModeChange={setViewMode}
        viewMode={viewMode}
      />

      <SwarmGraphSvg
        currentMaxSeq={effectiveSeq}
        edges={edges}
        height={layout.height}
        nodes={layout.nodes}
        width={layout.width}
      />

      <SwarmGraphPlaybackBar
        currentSeq={effectiveSeq}
        isLive={isLive}
        maxSeq={maxSeq}
        minSeq={minSeq}
        onFirst={() => { setPlaying(false); setPlaybackSeq(minSeq); }}
        onNext={() => { setPlaying(false); setPlaybackSeq(Math.min(maxSeq, effectiveSeq + 1)); }}
        onPrev={() => { setPlaying(false); setPlaybackSeq(Math.max(minSeq, effectiveSeq - 1)); }}
        onResetLive={() => { setPlaying(false); setPlaybackSeq(null); }}
        onScrub={(seq) => { setPlaying(false); setPlaybackSeq(seq >= maxSeq ? null : seq); }}
        onSpeedChange={setSpeed}
        onTogglePlay={() => {
          if (!playing && isLive && maxSeq > minSeq) setPlaybackSeq(minSeq);
          setPlaying((prev) => !prev);
        }}
        playing={playing}
        speed={speed}
      />

      <section className="rounded-xl border border-border bg-card p-3">
        <h4 className="text-[11px] font-medium uppercase tracking-wide text-muted">
          {t("graph.mentionsHeading")}
        </h4>
        {edges.length === 0 ? (
          <p className="mt-2 text-xs text-muted">{t("graph.noMentions")}</p>
        ) : (
          <ul className="mt-2 space-y-1.5">
            {edges.map((edge) => (
              <li key={`${edge.from}->${edge.to}`} className="flex flex-wrap items-center gap-1.5 rounded-lg bg-surface/70 px-2.5 py-1.5">
                <span className="font-mono font-medium">@{edge.from}</span>
                <ArrowRight aria-hidden="true" className="text-muted" size={12} />
                <span className="font-mono font-medium">@{edge.to}</span>
                <span className="font-mono text-[11px] text-muted tabular-nums">{t("graph.edgeCount", { count: edge.count })}</span>
                {edge.viaAll ? (
                  <Badge className="px-1.5 py-0 text-[10px]">{t("graph.legendViaAll")}</Badge>
                ) : null}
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
