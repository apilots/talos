import * as Popover from "@radix-ui/react-popover";
import { ChevronRight, Network } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  useSwarmSession,
  isLiveSwarmStatus,
  pickPreferredSwarm,
  swarmStatusTone,
} from "@/features/swarm";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";

export function SwarmMenu({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation("swarm");
  const session = useSwarmSession(sessionId);
  const openWindow = useAppStore(state => state.openWorkspaceWindow);
  if (!session) return null;
  const task = pickPreferredSwarm(session.tasks);
  const hasLiveSwarm = task && isLiveSwarmStatus(task.status);
  const memberCount = task?.plan.members.length ?? 0;
  const workingCount = task?.progress.filter(item => item.state === "running").length ?? 0;
  const waitingCount = memberCount - (task?.progress.filter(item => item.state !== "pending").length ?? 0);

  return (
    <Popover.Root>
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
            {task ? (
              <Badge tone={swarmStatusTone(task.status)} className="px-2 py-0 text-[10px]">
                {t(`status.${task.status}`)}
              </Badge>
            ) : null}
          </div>

          {task ? (
            <div className="space-y-2">
              <p className="truncate text-sm font-medium text-ink" title={task.objective}>
                {task.objective}
              </p>
              <div className="flex flex-wrap gap-1.5 text-[11px] text-muted">
                <span className="rounded bg-surface px-1.5 py-0.5 tabular-nums">
                  {t("card.members", { count: memberCount })}
                </span>
                <span className="rounded bg-surface px-1.5 py-0.5 tabular-nums">
                  {t("card.working", { count: workingCount })}
                </span>
                <span className="rounded bg-surface px-1.5 py-0.5 tabular-nums">
                  {t("card.waiting", { count: waitingCount })}
                </span>
              </div>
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
                  ...(task ? { swarmId: task.taskId } : {}),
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
