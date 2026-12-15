import { useTranslation } from "react-i18next";
import { cn } from "@/shared/lib/cn";
import { Badge } from "@/shared/ui/Badge";
import type { GraphViewMode } from "../swarmGraphLayout";

interface SwarmGraphHeaderProps {
  viewMode: GraphViewMode;
  hideInactive: boolean;
  expandAll: boolean;
  allMentionCount: number;
  onViewModeChange: (mode: GraphViewMode) => void;
  onToggleHideInactive: () => void;
  onToggleExpandAll: () => void;
}

export function SwarmGraphHeader({
  viewMode,
  hideInactive,
  expandAll,
  allMentionCount,
  onViewModeChange,
  onToggleHideInactive,
  onToggleExpandAll,
}: SwarmGraphHeaderProps) {
  const { t } = useTranslation("swarm");

  return (
    <div className="space-y-2.5">
      <header className="flex flex-wrap items-start justify-between gap-2">
        <div>
          <h3 className="text-sm font-semibold text-ink">{t("graph.title")}</h3>
          <p className="mt-0.5 text-xs text-muted">{t("graph.subtitle")}</p>
        </div>
        <div
          role="group"
          aria-label={t("graph.viewModeLabel")}
          className="inline-flex rounded-lg border border-border bg-surface p-0.5"
        >
          {(["hive", "mentions"] as const).map((mode) => (
            <button
              key={mode}
              type="button"
              aria-pressed={viewMode === mode}
              onClick={() => onViewModeChange(mode)}
              className={cn(
                "rounded-md px-2.5 py-1 text-xs font-medium transition",
                viewMode === mode ? "bg-card text-ink shadow-sm" : "text-muted hover:text-ink",
              )}
            >
              {t(`graph.${mode}View`)}
            </button>
          ))}
        </div>
      </header>

      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          aria-pressed={hideInactive}
          onClick={onToggleHideInactive}
          className={cn(
            "rounded-md border px-2.5 py-1 text-xs font-medium transition",
            hideInactive
              ? "border-brand bg-brand/10 text-brand"
              : "border-border bg-surface text-muted hover:text-ink",
          )}
        >
          {t("graph.hideInactive")}
        </button>
        {viewMode === "mentions" ? (
          <>
            <button
              type="button"
              aria-pressed={expandAll}
              onClick={onToggleExpandAll}
              className={cn(
                "rounded-md border px-2.5 py-1 text-xs font-medium transition",
                expandAll
                  ? "border-brand bg-brand/10 text-brand"
                  : "border-border bg-surface text-muted hover:text-ink",
              )}
            >
              {t("graph.expandAll")}
            </button>
            {!expandAll && allMentionCount > 0 ? (
              <Badge data-graph-all-badge="true" className="px-2 py-0.5 font-mono text-[10px] tabular-nums">
                {t("graph.allMentionsBadge", { count: allMentionCount })}
              </Badge>
            ) : null}
          </>
        ) : null}
      </div>
    </div>
  );
}
