import type { SwarmSummary } from "../view";
import type { AppProtocol } from "@talos/sdk-browser";
import { Crown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { isLiveSwarmStatus } from "../hooks/useSwarmQueries";
import { swarmStatusTone } from "../swarmPresentation";

interface SwarmCoordinatorCardProps {
  rootSession?: AppProtocol.SessionInfo;
  swarm: SwarmSummary;
  onJumpToBoardSeq?: (seq: number) => void;
}

export function SwarmCoordinatorCard({
  rootSession,
  swarm,
  onJumpToBoardSeq,
}: SwarmCoordinatorCardProps) {
  const { t } = useTranslation("swarm");
  const modelId = rootSession?.modelSelection?.modelRef.id;
  const live = isLiveSwarmStatus(swarm.status);

  return (
    <article
      data-swarm-member="coordinator"
      className="space-y-2 rounded-xl border border-brand/30 bg-brand/5 p-3"
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <Crown aria-hidden="true" className="shrink-0 text-brand" size={14} />
        <span className="font-mono text-sm font-semibold text-ink">@coordinator</span>
        <Badge className="px-1.5 py-0 text-[10px]">{t("members.coordinatorTitle")}</Badge>
        <Badge tone={swarmStatusTone(swarm.status)} className="px-1.5 py-0 text-[10px]">
          {t(`status.${swarm.status}`)}
        </Badge>
        {modelId ? (
          <Badge className="px-1.5 py-0 font-mono text-[10px]">{modelId}</Badge>
        ) : null}
        {swarm.latestSeq > 0 ? (
          <button
            type="button"
            onClick={() => onJumpToBoardSeq?.(swarm.latestSeq)}
            className="ml-auto font-mono text-[11px] text-brand tabular-nums hover:underline"
          >
            #{swarm.latestSeq}
          </button>
        ) : live ? (
          <span className="ml-auto font-mono text-[11px] text-muted">{t("members.noPostYet")}</span>
        ) : null}
      </div>
      {swarm.objective ? (
        <p className="line-clamp-2 text-xs leading-5 text-muted">{swarm.objective}</p>
      ) : null}
    </article>
  );
}
