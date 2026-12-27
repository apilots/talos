import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Clock3, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import { useProductScope } from "@/features/computers";
import { AutomationEditDialog, AutomationListRow, useAutomationList, type AutomationTask } from "@/features/automation";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";

export function AgentRoutines({
  active,
  agent,
  boundSessionId,
  beforeFirstContact,
  reachable,
  onCreatedBeforeFirstContact,
}: {
  active: boolean;
  agent: AppProtocol.AgentSummary;
  boundSessionId?: string;
  beforeFirstContact: boolean;
  reachable: boolean;
  onCreatedBeforeFirstContact?: () => void;
}) {
  const { t } = useTranslation(["agents", "automation", "common"]);
  const scope = useProductScope();
  const cache = useQueryClient();
  const [filter, setFilter] = useState<AppProtocol.AutomationListScope>("unfinished");
  const [editor, setEditor] = useState<AutomationTask | "create">();
  const createTriggerRef = useRef<HTMLButtonElement>(null);
  const nodeId = agent.agentRef.nodeId;
  const sessionId = boundSessionId ?? agent.conversationSessionId ?? undefined;
  const canCreate = Boolean(sessionId && reachable && agent.available && agent.enabled);
  const { tasks, entries, mutation } = useAutomationList({
    nodeId,
    sessionId,
    filter,
    enabled: active && reachable && Boolean(boundSessionId),
    onCreated: async () => {
      if (!beforeFirstContact) return;
      await Promise.all([
        cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] }),
        cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary", agent.agentRef] }),
      ]);
      onCreatedBeforeFirstContact?.();
    },
  });
  const error = tasks.error ?? mutation.error;

  return (
    <div className="space-y-4">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1" role="group" aria-label={t("agents:routines")}>
          {(["unfinished", "ended"] as const).map((value) => (
            <button
              key={value}
              type="button"
              aria-pressed={filter === value}
              className={`rounded-lg px-2.5 py-1 text-xs transition focus-visible:ring-2 focus-visible:ring-brand/25 ${
                filter === value ? "bg-selected text-ink" : "text-muted hover:bg-hover"
              }`}
              onClick={() => {
                setFilter(value);
                mutation.reset();
              }}
            >
              {t(`automation:${value}`)}
            </button>
          ))}
        </div>
        {canCreate ? (
          <Button
            ref={createTriggerRef}
            variant="secondary"
            className="px-2.5 py-1 text-xs"
            onClick={() => {
              mutation.reset();
              setEditor("create");
            }}
          >
            <Plus aria-hidden="true" size={13} />
            {t("agents:newRoutine")}
          </Button>
        ) : null}
      </div>

      {error && !editor ? (
        <p role="alert" className="rounded-xl border border-danger/20 px-3 py-2 text-xs text-danger">
          {userVisibleErrorMessage(error, "Automation could not be loaded.")}
        </p>
      ) : null}

      {!beforeFirstContact && tasks.isPending ? (
        <p role="status" className="py-6 text-center text-xs text-muted">{t("agents:loading")}</p>
      ) : beforeFirstContact || (!tasks.error && entries.length === 0) ? (
        <div className="py-8 text-center">
          <Clock3 aria-hidden="true" size={20} className="mx-auto mb-3 text-muted/60" />
          <p className="text-xs text-ink">{t("agents:noRoutines")}</p>
          <p className="mt-1.5 text-[11px] text-muted">{t("agents:noRoutinesHint")}</p>
        </div>
      ) : (
        <>
          <div className="divide-y divide-border/60">
            {entries.map((task) => (
              <AutomationListRow
                key={`${task.type}-${task.value.id}`}
                task={task}
                computerId={nodeId}
                openPath={null}
                pending={mutation.isPending}
                onEdit={(target) => {
                  mutation.reset();
                  setEditor(target);
                }}
                onAction={(action) => mutation.mutateAsync({ sessionId: task.value.sessionId, action })}
              />
            ))}
          </div>
          {tasks.hasNextPage ? (
            <Button
              variant="ghost"
              className="w-full text-xs"
              disabled={tasks.isFetchingNextPage}
              onClick={() => { void tasks.fetchNextPage(); }}
            >
              {t("automation:loadMore")}
            </Button>
          ) : null}
        </>
      )}

      {editor && sessionId ? (
        <AutomationEditDialog
          key={editor === "create" ? "create" : `${editor.type}-${editor.value.id}`}
          task={editor === "create" ? undefined : editor}
          fallbackFocusRef={editor === "create" ? createTriggerRef : undefined}
          pending={mutation.isPending}
          error={mutation.error ? userVisibleErrorMessage(
            mutation.error,
            editor === "create" ? t("agents:createRoutineFailed") : "Automation update failed.",
          ) : undefined}
          onClose={() => {
            setEditor(undefined);
            mutation.reset();
          }}
          onSave={(action) => mutation.mutateAsync({
            sessionId: editor === "create" ? sessionId : editor.value.sessionId,
            action,
          })}
        />
      ) : null}
    </div>
  );
}
