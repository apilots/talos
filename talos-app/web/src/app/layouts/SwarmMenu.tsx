import { useSwarmAvailable } from "@/features/swarm";
import * as Popover from "@radix-ui/react-popover";
import { ChevronRight, Network, ShieldAlert } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  countActiveRosterMembers,
  isLiveSwarmStatus,
  pickPreferredSwarm,
  swarmStatusTone,
  useSwarmDetailQuery,
  useSwarmListQuery,
} from "@/features/swarm";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";

export function SwarmMenu(props: Parameters<typeof ConnectedSwarmMenu>[0]) {
  return useSwarmAvailable() ? <ConnectedSwarmMenu {...props} /> : null;
}

function ConnectedSwarmMenu({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation("swarm");
  const [open, setOpen] = useState(false);
  const openWindow = useAppStore((state) => state.openWorkspaceWindow);
  const listQuery = useSwarmListQuery(sessionId, true);
  const swarms = listQuery.data?.swarms ?? [];
  const activeSwarm = pickPreferredSwarm(swarms);
  const detailQuery = useSwarmDetailQuery(
    sessionId,
    activeSwarm?.swarmId,
    Boolean(activeSwarm) && (open || isLiveSwarmStatus(activeSwarm?.status)),
  );
  const pendingApprovals = detailQuery.data?.pendingApprovalCount ?? 0;
  const members = detailQuery.data?.members ?? [];
  const activeMemberCount = countActiveRosterMembers(members);
  const workingCount = members.filter((member) => member.activityState === "working").length;
  const waitingCount = members.filter((member) => member.progress ? member.progress === "pending" : member.activityState === "waiting").length;
  const hasLiveSwarm = Boolean(activeSwarm && isLiveSwarmStatus(activeSwarm.status));

  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger asChild>
        <Button
          variant="ghost"
          className="relative shrink-0 gap-1.5 p-2 data-[state=open]:bg-selected"
          aria-label={t("menuLabel")}
          title={t("menuLabel")}
        >
          <Network size={16} aria-hidden="true" className={hasLiveSwarm ? "text-brand" : undefined} />
          {hasLiveSwarm ? (
            <span
              aria-hidden="true"
              className="size-1.5 rounded-full bg-brand"
            />
          ) : null}
          {pendingApprovals > 0 ? (
            <span
              aria-label={t("card.approvals", { count: pendingApprovals })}
              className="inline-flex min-w-4 items-center justify-center rounded-full bg-warning/20 px-1 text-[10px] font-semibold leading-4 text-warning tabular-nums"
            >
              {pendingApprovals}
            </span>
          ) : null}
        </Button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          align="end"
          sideOffset={6}
          collisionPadding={12}
          aria-label={t("menuLabel")}
          className="z-50 w-72 max-w-[calc(100vw-24px)] rounded-2xl border border-border bg-card p-3 text-sm text-ink shadow-panel"
        >
          <div className="flex items-center justify-between gap-2 pb-2">
            <span className="text-xs font-medium text-muted">{t("title")}</span>
            {activeSwarm ? (
              <Badge tone={swarmStatusTone(activeSwarm.status)} className="px-2 py-0 text-[10px]">
                {t(`status.${activeSwarm.status}`)}
              </Badge>
            ) : null}
          </div>

          {listQuery.error ? (
            <p role="alert" className="py-2 text-xs text-danger">
              {userVisibleErrorMessage(listQuery.error, t("errors.loadFailed"))}
            </p>
          ) : activeSwarm ? (
            <div className="space-y-2">
              <p className="truncate text-sm font-medium text-ink" title={activeSwarm.title}>
                {activeSwarm.title}
              </p>
              <div className="flex flex-wrap gap-1.5 text-[11px] text-muted">
                <span className="rounded bg-surface px-1.5 py-0.5 tabular-nums">
                  {t("card.members", { count: activeMemberCount })}
                </span>
                <span className="rounded bg-surface px-1.5 py-0.5 tabular-nums">
                  {t("card.working", { count: workingCount })}
                </span>
                <span className="rounded bg-surface px-1.5 py-0.5 tabular-nums">
                  {t("card.waiting", { count: waitingCount })}
                </span>
              </div>
              {pendingApprovals > 0 ? (
                <p className="flex items-center gap-1 text-xs font-medium text-warning">
                  <ShieldAlert aria-hidden="true" size={13} />
                  {t("card.approvals", { count: pendingApprovals })}
                </p>
              ) : null}
            </div>
          ) : (
            <div className="space-y-1 py-1 text-xs text-muted">
              <p>{t("menuEmpty")}</p>
              <p>{t("menuStartHint")}</p>
            </div>
          )}

          <Popover.Close asChild>
            <button
              type="button"
              aria-label={t("openSwarmPanel")}
              onClick={() =>
                openWindow({
                  kind: "swarm",
                  sessionId,
                  ...(activeSwarm ? { swarmId: activeSwarm.swarmId } : {}),
                })
              }
              className="mt-3 flex min-h-9 w-full items-center gap-2 rounded-lg border border-divider bg-surface px-2.5 py-1.5 text-xs font-medium text-ink hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand"
            >
              <Network aria-hidden="true" size={14} className="text-brand" />
              <span>{t("openSwarmPanel")}</span>
              <ChevronRight aria-hidden="true" className="ml-auto text-muted" size={14} />
            </button>
          </Popover.Close>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
