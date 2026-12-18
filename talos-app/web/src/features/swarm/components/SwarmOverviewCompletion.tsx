import { CheckCircle2, ChevronDown, Circle } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import type { CompletionSummary } from "../swarmOverviewHelpers";

interface SwarmOverviewCompletionProps {
  summary: CompletionSummary;
  onJumpToMember?: (memberName: string) => void;
}

export function SwarmOverviewCompletion({
  summary,
  onJumpToMember,
}: SwarmOverviewCompletionProps) {
  const { t } = useTranslation("swarm");
  const [expanded, setExpanded] = useState(true);

  if (summary.totalCount === 0) return null;

  const percent = Math.round((summary.doneCount / summary.totalCount) * 100);

  return (
    <section className="rounded-xl border border-border bg-card p-3.5" data-swarm-completion="true">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded((prev) => !prev)}
        className="flex w-full items-center justify-between gap-2 text-left"
      >
        <span className="text-xs font-medium text-ink">
          {t("overview.completionSummary", { done: summary.doneCount, total: summary.totalCount })}
        </span>
        <div className="flex items-center gap-2">
          <span className="font-mono text-[11px] text-muted tabular-nums">{percent}%</span>
          <ChevronDown
            aria-hidden="true"
            size={14}
            className={expanded ? "rotate-180 text-muted transition" : "text-muted transition"}
          />
        </div>
      </button>
      <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-surface">
        <div
          className="h-full rounded-full bg-success transition-all"
          style={{ width: `${percent}%` }}
        />
      </div>
      {expanded ? (
        <ul className="mt-3 space-y-1.5">
          {summary.items.map((item) => (
            <li
              key={item.name}
              className="flex items-start gap-2 rounded-lg bg-surface/60 px-2.5 py-1.5 text-xs"
            >
              {item.done ? (
                <CheckCircle2 aria-hidden="true" className="mt-0.5 shrink-0 text-success" size={13} />
              ) : (
                <Circle aria-hidden="true" className="mt-0.5 shrink-0 text-muted" size={13} />
              )}
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5">
                  {onJumpToMember ? (
                    <button
                      type="button"
                      onClick={() => onJumpToMember(item.name)}
                      className="font-mono font-medium text-ink hover:text-brand hover:underline"
                    >
                      @{item.name}
                    </button>
                  ) : (
                    <span className="font-mono font-medium text-ink">@{item.name}</span>
                  )}
                  <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${item.role}`)}</Badge>
                </div>
                {item.snippet ? (
                  <p className="mt-0.5 line-clamp-1 text-[11px] text-muted">{item.snippet}</p>
                ) : null}
              </div>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}
