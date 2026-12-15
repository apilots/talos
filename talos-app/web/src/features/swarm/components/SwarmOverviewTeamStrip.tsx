import type { AppProtocol } from "@talos/sdk-browser";
import { Crown, Users } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "@/shared/lib/cn";
import { Badge } from "@/shared/ui/Badge";
import { memberActivityTone, swarmStatusTone } from "../swarmPresentation";

interface SwarmOverviewTeamStripProps {
  swarm: AppProtocol.SwarmSummary;
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
  rootSession?: AppProtocol.SessionInfo;
  onOpenAllMembers?: () => void;
  onOpenMemberDetail?: (memberName: string) => void;
}

function dotToneClass(state: AppProtocol.SwarmMemberActivityState): string {
  switch (memberActivityTone(state)) {
    case "success":
      return "bg-success";
    case "warning":
      return "bg-warning";
    case "danger":
      return "bg-danger";
    case "default":
      return "bg-muted";
  }
}

export function SwarmOverviewTeamStrip({
  swarm,
  members,
  rootSession,
  onOpenAllMembers,
  onOpenMemberDetail,
}: SwarmOverviewTeamStripProps) {
  const { t } = useTranslation("swarm");
  const standingMembers = members.filter((member) => member.activityState !== "removed");
  const coordinatorModel = rootSession?.modelSelection?.modelRef.id;

  return (
    <section className="space-y-2.5 rounded-xl border border-border bg-card p-3.5" data-swarm-team-strip="true">
      <div className="flex items-center justify-between gap-2">
        <h3 className="flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-muted">
          <Users aria-hidden="true" size={12} />
          <span>{t("overview.teamHeading")}</span>
        </h3>
        <span className="font-mono text-[11px] text-muted tabular-nums">
          {standingMembers.length}
        </span>
      </div>

      <div className="flex flex-wrap items-center gap-1.5 rounded-lg border border-brand/25 bg-brand/5 px-2.5 py-2 text-xs">
        <Crown aria-hidden="true" className="shrink-0 text-brand" size={13} />
        <span className="font-mono font-semibold text-ink">@coordinator</span>
        <Badge className="px-1.5 py-0 text-[10px]">{t("overview.coordinatorRole")}</Badge>
        <Badge tone={swarmStatusTone(swarm.status)} className="px-1.5 py-0 text-[10px]">
          {t(`status.${swarm.status}`)}
        </Badge>
        {coordinatorModel ? (
          <span className="ml-auto rounded bg-surface px-1.5 py-0.5 font-mono text-[10px] text-muted">
            {coordinatorModel}
          </span>
        ) : null}
      </div>

      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onClick={onOpenAllMembers}
          className="inline-flex items-center gap-1 rounded-full border border-border bg-surface px-2.5 py-1 text-xs font-medium text-ink transition hover:border-brand/50 hover:text-brand"
        >
          <span>{t("overview.teamAll")}</span>
        </button>
        {standingMembers.map((member) => (
          <button
            key={member.memberName}
            type="button"
            data-team-chip={member.memberName}
            onClick={() => onOpenMemberDetail?.(member.memberName)}
            className="inline-flex items-center gap-1.5 rounded-full border border-border bg-surface/70 px-2.5 py-1 font-mono text-xs text-ink transition hover:border-brand/50 hover:bg-hover"
          >
            <span aria-hidden="true" className={cn("size-1.5 rounded-full", dotToneClass(member.activityState))} />
            <span>@{member.memberName}</span>
          </button>
        ))}
      </div>
    </section>
  );
}
