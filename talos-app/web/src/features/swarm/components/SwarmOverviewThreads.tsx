import { ArrowUpRight, CheckCircle2, ChevronDown, Circle } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import type { ThreadGroup, ThreadMemberItem } from "../swarmOverviewHelpers";
import { memberActivityTone } from "../swarmPresentation";

interface SwarmOverviewThreadsProps {
  groups: ReadonlyArray<ThreadGroup>;
  onJumpToMember?: (memberName: string) => void;
  onJumpToBoard?: (seq?: number) => void;
}

export function SwarmOverviewThreads({
  groups,
  onJumpToMember,
  onJumpToBoard,
}: SwarmOverviewThreadsProps) {
  const { t } = useTranslation("swarm");
  const [expandedItems, setExpandedItems] = useState<ReadonlySet<string>>(() => new Set());

  if (groups.length === 0) return null;

  const toggleItem = (key: string) => {
    setExpandedItems((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  return (
    <section className="space-y-3 rounded-xl border border-border bg-card p-3.5" data-swarm-threads="true">
      <h3 className="text-xs font-medium uppercase tracking-wide text-muted">
        {t("overview.threadsHeading")}
      </h3>
      <div className="space-y-3">
        {groups.map((group) => {
          const pct = group.totalCount > 0 ? Math.round((group.doneCount / group.totalCount) * 100) : 0;
          return (
            <div key={group.key} className="space-y-2 rounded-lg border border-divider bg-surface/40 p-2.5">
              <div className="flex items-center justify-between gap-2 text-xs">
                <span className="font-medium text-ink">{t(`overview.threadGroup.${group.key}`)}</span>
                <span className="font-mono text-[11px] text-muted tabular-nums">
                  {t("overview.groupDone", { done: group.doneCount, total: group.totalCount })}
                </span>
              </div>
              <div className="h-1 w-full overflow-hidden rounded-full bg-surface">
                <div className="h-full rounded-full bg-brand transition-all" style={{ width: `${pct}%` }} />
              </div>
              <ul className="space-y-1.5">
                {group.items.map((item) => (
                  <ThreadItemRow
                    key={item.name}
                    expanded={expandedItems.has(item.name)}
                    item={item}
                    onJumpToBoard={onJumpToBoard}
                    onJumpToMember={onJumpToMember}
                    onToggle={() => toggleItem(item.name)}
                  />
                ))}
              </ul>
            </div>
          );
        })}
      </div>
    </section>
  );
}

function ThreadItemRow({
  item,
  expanded,
  onToggle,
  onJumpToMember,
  onJumpToBoard,
}: {
  item: ThreadMemberItem;
  expanded: boolean;
  onToggle: () => void;
  onJumpToMember?: (memberName: string) => void;
  onJumpToBoard?: (seq?: number) => void;
}) {
  const { t } = useTranslation("swarm");
  return (
    <li className="rounded-lg border border-divider bg-card px-2.5 py-2 text-xs">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={onToggle}
        className="flex w-full flex-wrap items-center gap-1.5 text-left"
      >
        {item.done ? (
          <CheckCircle2 aria-hidden="true" className="shrink-0 text-success" size={13} />
        ) : (
          <Circle aria-hidden="true" className="shrink-0 text-muted" size={13} />
        )}
        <span className="font-mono font-medium text-ink">@{item.name}</span>
        <Badge className="px-1.5 py-0 text-[10px]">
          {item.role === "coordinator" ? t("overview.coordinatorRole") : t(`role.${item.role}`)}
        </Badge>
        {item.activityState ? (
          <Badge tone={memberActivityTone(item.activityState)} className="px-1.5 py-0 text-[10px]">
            {t(`activity.${item.activityState}`)}
          </Badge>
        ) : null}
        {item.modelId ? (
          <span className="rounded bg-surface px-1.5 py-0.5 font-mono text-[10px] text-muted">
            {item.modelId}
          </span>
        ) : null}
        <ChevronDown
          aria-hidden="true"
          size={13}
          className={expanded ? "ml-auto rotate-180 text-muted" : "ml-auto text-muted"}
        />
      </button>
      {expanded ? (
        <div className="mt-2 space-y-1.5 border-t border-divider pt-2 text-[11px] text-muted">
          {item.snippet ? <p className="whitespace-pre-wrap text-ink">{item.snippet}</p> : null}
          {item.ownedPaths.length > 0 ? (
            <p className="font-mono">{t("overview.ownedPaths")}: {item.ownedPaths.join(", ")}</p>
          ) : null}
          <div className="flex flex-wrap items-center gap-1.5 pt-1">
            {!item.isCoordinator && onJumpToMember ? (
              <Button type="button" variant="ghost" className="h-6 px-2 text-[11px]" onClick={() => onJumpToMember(item.name)}>
                {t("overview.jumpToMember")}<ArrowUpRight aria-hidden="true" size={11} />
              </Button>
            ) : null}
            {onJumpToBoard ? (
              <Button
                type="button"
                variant="ghost"
                className="h-6 px-2 text-[11px]"
                onClick={() => onJumpToBoard(item.lastPostSeq > 0 ? item.lastPostSeq : undefined)}
              >
                {item.lastPostSeq > 0 ? `#${item.lastPostSeq}` : t("overview.jumpToBoard")}
                <ArrowUpRight aria-hidden="true" size={11} />
              </Button>
            ) : null}
          </div>
        </div>
      ) : null}
    </li>
  );
}
