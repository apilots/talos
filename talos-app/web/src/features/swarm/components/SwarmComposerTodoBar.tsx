import { ChevronDown, Network } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { useSwarmSession } from "../SwarmProvider";
import { pickPreferredSwarm, swarmStatusTone } from "../swarmPresentation";

export function SessionSwarmTodoBar({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation("swarm");
  const session = useSwarmSession(sessionId);
  const openWindow = useAppStore(state => state.openWorkspaceWindow);
  const task = session && pickPreferredSwarm(session.tasks);
  if (!task) return null;

  return (
    <div className="mb-2 flex items-start gap-2 rounded-2xl border border-border bg-card px-3.5 py-2 text-xs text-ink">
      <details key={task.taskId} className="group min-w-0 flex-1">
        <summary aria-label={t("composerTodo.toggleList")} className="flex h-7 cursor-pointer items-center gap-1.5">
          <ChevronDown aria-hidden="true" size={14} className="shrink-0 text-muted group-open:rotate-180" />
          <Network aria-hidden="true" size={14} className="shrink-0 text-brand" />
          <span className="truncate font-semibold">{task.objective}</span>
          <Badge tone={swarmStatusTone(task.status)}>{t(`status.${task.status}`)}</Badge>
        </summary>
        <p className="mt-1 text-muted">
          {t("overview.completionSummary", {
            done: task.progress.filter(item => item.state === "completed").length,
            total: task.plan.members.length,
          })}
        </p>
        <ul className="mt-2 max-h-40 space-y-1 overflow-y-auto">
          {task.plan.members.map(member => {
            const state = task.progress.find(item => item.memberId === member.memberId)?.state ?? "pending";
            return (
              <li key={member.memberId} className="flex gap-2">
                <span className="font-mono">@{member.name}</span>
                <span className="flex-1 truncate text-muted">{member.responsibility}</span>
                <span>{t(`progress.${state}`)}</span>
              </li>
            );
          })}
        </ul>
      </details>
      <Button variant="secondary" className="h-7 shrink-0 px-2 text-xs"
        onClick={() => openWindow({ kind: "swarm", sessionId, swarmId: task.taskId })}>
        {t("openSwarmArrow")}
      </Button>
    </div>
  );
}
