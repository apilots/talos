import type { AppProtocol } from "@talos/sdk-browser";
import { Network, ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { swarmStatusTone } from "../swarmPresentation";

interface SwarmCardProps {
  notice: AppProtocol.SwarmCardNotice;
  sessionId?: string;
  onOpenSwarm?: (swarmId: string) => void;
}

export function SwarmCard({ notice, onOpenSwarm }: SwarmCardProps) {
  const { t } = useTranslation("swarm");
  const milestoneText = notice.summary?.trim() || notice.objective;

  return (
    <section
      aria-label={notice.title}
      data-swarm-card={notice.swarmId}
      data-swarm-card-status={notice.status}
      className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border/80 bg-card/85 px-3 py-2 text-xs text-ink"
    >
      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <Network aria-hidden="true" className="shrink-0 text-brand" size={14} />
          <h3 className="truncate text-xs font-semibold text-ink">{notice.title}</h3>
          <Badge tone={swarmStatusTone(notice.status)} className="px-1.5 py-0 text-[10px]">
            {t(`status.${notice.status}`)}
          </Badge>
          <span className="font-mono text-[11px] text-muted tabular-nums">#{notice.latestSeq}</span>
          {notice.pausedApprovalCount > 0 ? (
            <span className="inline-flex items-center gap-1 rounded bg-warning/15 px-1.5 py-0 text-[10px] font-medium text-warning tabular-nums">
              <ShieldAlert aria-hidden="true" size={11} />
              {t("card.approvals", { count: notice.pausedApprovalCount })}
            </span>
          ) : null}
        </div>
        {milestoneText ? (
          <p className="line-clamp-1 text-[11px] text-muted">{milestoneText}</p>
        ) : null}
      </div>

      {onOpenSwarm ? (
        <Button
          type="button"
          variant="secondary"
          className="h-7 shrink-0 px-2.5 py-0 text-[11px]"
          onClick={() => onOpenSwarm(notice.swarmId)}
        >
          {t("openSwarmArrow")}
        </Button>
      ) : null}
    </section>
  );
}
