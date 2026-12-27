import type { AppProtocol } from "@talos/sdk-browser";
import { Network } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  SwarmBoardTab,
  SwarmMembersTab,
  SwarmOverviewTab,
  SwarmStartForm,
  isLiveSwarmStatus,
  pickPreferredSwarm,
  swarmStatusTone,
  useSwarmSession,
  type SwarmSession,
} from "@/features/swarm";
import { cn } from "@/shared/lib/cn";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { Select } from "@/shared/ui/Select";

const tabs = ["overview", "board", "members"] as const;
type SwarmTab = typeof tabs[number];

export function SwarmPanel({ sessionId, swarmId, create }: {
  sessionId: string;
  swarmId?: string;
  create?: boolean;
}) {
  const session = useSwarmSession(sessionId);
  const openWindow = useAppStore(state => state.openWorkspaceWindow);
  if (!session) return null;
  const key = [session.scope, session.nodeId, sessionId];
  const selected = session.tasks.find(task => task.taskId === swarmId) ?? pickPreferredSwarm(session.tasks);
  const selectTask = (id: string) => openWindow({ kind: "swarm", sessionId, swarmId: id });

  if (create || !selected) {
    return <SwarmStartForm key={JSON.stringify(key)} session={session} onStarted={selectTask}
      onCancel={selected ? () => selectTask(selected.taskId) : undefined} />;
  }
  return <TaskPanel key={JSON.stringify([...key, selected.taskId])} session={session}
    selected={selected} selectTask={selectTask} onCreate={() => openWindow({ kind: "swarm", sessionId, create: true })} />;
}

function TaskPanel({ session, selected, selectTask, onCreate }: {
  session: SwarmSession;
  selected: AppProtocol.SwarmTaskSnapshot;
  selectTask: (taskId: string) => void;
  onCreate: () => void;
}) {
  const { t } = useTranslation("swarm");
  const [tab, setTab] = useState<SwarmTab>("overview");
  const tabCount = (item: SwarmTab) => {
    if (item === "board") return selected.latestSeq;
    if (item === "members") return selected.plan.members.length;
  };

  return (
    <div className="flex h-full min-h-0 flex-col" data-swarm-panel={selected.taskId}>
      <header className="flex flex-wrap items-center gap-2 border-b border-divider px-4 py-2.5">
        <Network aria-hidden="true" className="shrink-0 text-brand" size={16} />
        {session.tasks.length > 1 ? (
          <Select
            aria-label={t("selectSwarm")}
            className="h-7 min-w-0 max-w-56 flex-1 rounded-md px-2 text-xs font-medium"
            options={session.tasks.map((entry) => ({ value: entry.taskId, label: entry.objective }))}
            value={selected.taskId}
            onValueChange={selectTask}
          />
        ) : (
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-ink">
            {selected.objective}
          </h2>
        )}
        {selected.status === "active" ? (
          <span
            data-swarm-live-pill="true"
            className="inline-flex items-center gap-1 rounded-full bg-success/15 px-2 py-0.5 text-[10px] font-semibold text-success"
          >
            <span aria-hidden="true">●</span>
            <span>{t("header.live")}</span>
          </span>
        ) : null}
        <Badge tone={swarmStatusTone(selected.status)} className="px-2 py-0.5 text-[10px]">
          {t(`status.${selected.status}`)}
        </Badge>
        {!session.tasks.some(task => isLiveSwarmStatus(task.status)) ? (
          <Button
            type="button"
            variant="ghost"
            className="h-7 shrink-0 px-2 text-xs"
            onClick={onCreate}
          >
            {t("header.newSwarm")}
          </Button>
        ) : null}
      </header>

      <div role="tablist" aria-label={t("title")} className="flex shrink-0 items-center gap-1 border-b border-divider px-3 py-1.5">
        {tabs.map((item) => {
          const count = tabCount(item);
          return (
            <button
              key={item}
              type="button"
              role="tab"
              aria-selected={tab === item}
              onClick={() => setTab(item)}
              className={cn(
                "inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition",
                tab === item ? "bg-selected text-ink" : "text-muted hover:bg-hover hover:text-ink",
              )}
            >
              <span>{t(`tabs.${item}`)}</span>
              {count != null ? (
                <span className="rounded-full bg-surface px-1.5 py-0 font-mono text-[10px] text-muted tabular-nums">
                  {count}
                </span>
              ) : null}
            </button>
          );
        })}
      </div>

      <div key={JSON.stringify(selected.revision)} className="min-h-0 flex-1 overflow-y-auto">
        {tab === "overview" ? (
          <SwarmOverviewTab session={session} task={selected} />
        ) : tab === "board" ? (
          <SwarmBoardTab session={session} task={selected} />
        ) : (
          <SwarmMembersTab task={selected} />
        )}
      </div>
    </div>
  );
}
