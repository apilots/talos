import type { AppProtocol } from "@talos/sdk-browser";
import { Check, Network, ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { useConfirmSwarmMutation } from "../hooks/useSwarmQueries";
import { swarmStatusTone } from "../swarmPresentation";

interface SwarmCardProps {
  notice: AppProtocol.SwarmCardNotice;
  sessionId?: string;
  onOpenSwarm?: (swarmId: string) => void;
}

export function SwarmCard({ notice, sessionId, onOpenSwarm }: SwarmCardProps) {
  const { t } = useTranslation("swarm");
  const confirmMutation = useConfirmSwarmMutation(sessionId ?? "");
  const needsConfirmation = notice.status === "pendingConfirmation" && !notice.planConfirmed;

  return (
    <section
      aria-label={notice.title}
      data-swarm-card={notice.swarmId}
      className="rounded-2xl border border-border bg-card p-4 text-sm text-ink shadow-sm"
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Network aria-hidden="true" className="shrink-0 text-brand" size={16} />
          <h3 className="truncate text-sm font-semibold text-ink">{notice.title}</h3>
        </div>
        <Badge tone={swarmStatusTone(notice.status)}>{t(`status.${notice.status}`)}</Badge>
      </div>
      <p className="mt-2 line-clamp-2 text-xs leading-5 text-muted">
        {notice.summary?.trim() || notice.objective}
      </p>
      <div className="mt-3 flex flex-wrap items-center gap-2 text-xs text-muted">
        <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
          {t("card.members", { count: notice.memberCount })}
        </span>
        <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
          {t("card.working", { count: notice.workingCount })}
        </span>
        <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
          {t("card.waiting", { count: notice.waitingCount })}
        </span>
        {notice.pausedApprovalCount > 0 ? (
          <span className="inline-flex items-center gap-1 rounded-md bg-warning/15 px-2 py-0.5 font-medium text-warning tabular-nums">
            <ShieldAlert aria-hidden="true" size={12} />
            {t("card.approvals", { count: notice.pausedApprovalCount })}
          </span>
        ) : null}
        <span className="ml-auto font-mono text-[11px] tabular-nums text-muted">
          #{notice.latestSeq}
        </span>
      </div>
      {confirmMutation.error ? (
        <p role="alert" className="mt-2 text-xs text-danger">
          {userVisibleErrorMessage(confirmMutation.error, t("errors.actionFailed"))}
        </p>
      ) : null}
      <div className="mt-3 flex flex-wrap items-center gap-2">
        {needsConfirmation && sessionId ? (
          <Button
            type="button"
            variant="primary"
            className="h-8 px-3 py-1 text-xs"
            disabled={confirmMutation.isPending}
            onClick={() => confirmMutation.mutate(notice.swarmId)}
          >
            <Check aria-hidden="true" size={13} />
            {confirmMutation.isPending ? t("card.confirming") : t("card.confirmPlan")}
          </Button>
        ) : null}
        {onOpenSwarm ? (
          <Button
            type="button"
            variant="secondary"
            className="h-8 px-3 py-1 text-xs"
            onClick={() => onOpenSwarm(notice.swarmId)}
          >
            {t("openPanel")}
          </Button>
        ) : null}
      </div>
    </section>
  );
}
