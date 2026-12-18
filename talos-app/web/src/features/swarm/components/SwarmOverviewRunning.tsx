import { ArrowUpRight, Play } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { memberActivityTone } from "../swarmPresentation";
import type { RunningMemberItem } from "../swarmOverviewHelpers";

interface SwarmOverviewRunningProps {
  items: ReadonlyArray<RunningMemberItem>;
  onJumpToMember?: (memberName: string) => void;
  onJumpToBoard?: (seq?: number) => void;
}

export function SwarmOverviewRunning({
  items,
  onJumpToMember,
  onJumpToBoard,
}: SwarmOverviewRunningProps) {
  const { t } = useTranslation("swarm");

  return (
    <section className="rounded-xl border border-border bg-card p-3.5" data-swarm-running="true">
      <div className="flex items-center justify-between gap-2">
        <h3 className="flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-muted">
          <Play aria-hidden="true" className="text-success" size={12} />
          <span>{t("overview.runningHeading", { count: items.length })}</span>
        </h3>
      </div>
      {items.length === 0 ? (
        <p className="mt-2 text-xs text-muted">{t("overview.noRunning")}</p>
      ) : (
        <ul className="mt-2.5 space-y-2">
          {items.map(({ member, snippet, lastPostSeq }) => (
            <li
              key={member.memberName}
              className="rounded-lg border border-divider bg-surface/60 p-2.5 text-xs"
            >
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="font-mono font-semibold text-ink">@{member.memberName}</span>
                <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${member.role}`)}</Badge>
                <Badge tone={memberActivityTone(member.activityState)} className="px-1.5 py-0 text-[10px]">
                  {t(`activity.${member.activityState}`)}
                </Badge>
                <div className="ml-auto flex items-center gap-1">
                  {onJumpToMember ? (
                    <Button
                      type="button"
                      variant="ghost"
                      className="h-6 px-1.5 text-[11px]"
                      onClick={() => onJumpToMember(member.memberName)}
                    >
                      {t("overview.jumpToMember")}
                      <ArrowUpRight aria-hidden="true" size={11} />
                    </Button>
                  ) : null}
                  {onJumpToBoard ? (
                    <Button
                      type="button"
                      variant="ghost"
                      className="h-6 px-1.5 text-[11px]"
                      onClick={() => onJumpToBoard(lastPostSeq > 0 ? lastPostSeq : undefined)}
                    >
                      {lastPostSeq > 0 ? `#${lastPostSeq}` : t("overview.jumpToBoard")}
                      <ArrowUpRight aria-hidden="true" size={11} />
                    </Button>
                  ) : null}
                </div>
              </div>
              {snippet ? (
                <p className="mt-1 line-clamp-2 text-xs text-muted">{snippet}</p>
              ) : null}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
