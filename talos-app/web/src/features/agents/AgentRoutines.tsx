import { useRef, useState, type RefObject } from "react";
import { useInfiniteQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { Clock3, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-core";
import { useProductScope } from "@/features/computers";
import { AutomationEditDialog, AutomationListRow, type AutomationTask } from "@/features/automation";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/shared/ui/Dialog";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";

const MAX_U32 = 4_294_967_295;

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
  const [editing, setEditing] = useState<AutomationTask>();
  const [creating, setCreating] = useState(false);
  const createTriggerRef = useRef<HTMLButtonElement>(null);
  const nodeId = agent.agentRef.nodeId;
  const sessionId = boundSessionId ?? agent.conversationSessionId ?? undefined;
  const canList = active && reachable && Boolean(boundSessionId);
  const canCreate = Boolean(sessionId && reachable && agent.available && agent.enabled);

  const tasks = useInfiniteQuery({
    queryKey: ["talos", scope, "automation", "list", nodeId, boundSessionId ?? null, filter],
    initialPageParam: null as string | null,
    queryFn: async ({ pageParam }) =>
      (await getTalosClient({ nodeId, sessionId: boundSessionId })).automation.list({
        sessionId: boundSessionId!,
        scope: filter,
        cursor: pageParam,
        limit: 30,
      }),
    getNextPageParam: (page) => page.nextCursor ?? undefined,
    enabled: canList,
    refetchInterval: canList ? 5_000 : false,
    retry: false,
  });

  const mutation = useMutation({
    mutationFn: async (request: AppProtocol.AutomationRequest) =>
      (await getTalosClient({ nodeId, sessionId: request.sessionId })).automation.execute(request),
    onSuccess: async (_result, request) => {
      await cache.invalidateQueries({ queryKey: ["talos", scope, "automation"] });
      if (
        beforeFirstContact &&
        ((request.action.target === "goal" && request.action.action.type === "create") ||
          (request.action.target === "loop" && request.action.action.type === "create"))
      ) {
        await Promise.all([
          cache.invalidateQueries({ queryKey: ["talos", scope, "agents"] }),
          cache.invalidateQueries({ queryKey: ["talos", scope, "agent-summary", agent.agentRef] }),
        ]);
        onCreatedBeforeFirstContact?.();
      }
    },
  });

  const entries = boundSessionId ? (tasks.data?.pages.flatMap((page) => page.data) ?? []) : [];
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
              setCreating(true);
            }}
          >
            <Plus aria-hidden="true" size={13} />
            {t("agents:newRoutine")}
          </Button>
        ) : null}
      </div>

      {error && !creating && !editing ? (
        <p role="alert" className="rounded-xl border border-danger/20 px-3 py-2 text-xs text-danger">
          {userVisibleErrorMessage(error, "Automation could not be loaded.")}
        </p>
      ) : null}

      {beforeFirstContact ? (
        <div className="py-8 text-center">
          <Clock3 aria-hidden="true" size={20} className="mx-auto mb-3 text-muted/60" />
          <p className="text-xs text-ink">{t("agents:noRoutines")}</p>
          <p className="mt-1.5 text-[11px] text-muted">{t("agents:noRoutinesHint")}</p>
        </div>
      ) : tasks.isPending ? (
        <p role="status" className="py-6 text-center text-xs text-muted">{t("agents:loading")}</p>
      ) : !tasks.error && entries.length === 0 ? (
        <div className="py-8 text-center">
          <Clock3 aria-hidden="true" size={20} className="mx-auto mb-3 text-muted/60" />
          <p className="text-xs text-ink">{t("agents:noRoutines")}</p>
          <p className="mt-1.5 text-[11px] text-muted">{t("agents:noRoutinesHint")}</p>
        </div>
      ) : (
        <>
          <div className="divide-y divide-border/60">
            {entries.map((entry) => {
              const task: AutomationTask = entry.type === "goal"
                ? { type: "goal", value: entry.goal }
                : { type: "loop", value: entry.loopTask };
              return (
                <AutomationListRow
                  key={`${task.type}-${task.value.id}`}
                  task={task}
                  computerId={nodeId}
                  openPath={null}
                  pending={mutation.isPending}
                  onEdit={(target) => {
                    mutation.reset();
                    setEditing(target);
                  }}
                  onAction={(action) => mutation.mutateAsync({ sessionId: task.value.sessionId, action })}
                />
              );
            })}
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

      {editing ? (
        <AutomationEditDialog
          key={`${editing.type}-${editing.value.id}`}
          task={editing}
          pending={mutation.isPending}
          error={mutation.error ? userVisibleErrorMessage(mutation.error, "Automation update failed.") : undefined}
          onClose={() => {
            setEditing(undefined);
            mutation.reset();
          }}
          onSave={(action) => mutation.mutateAsync({ sessionId: editing.value.sessionId, action })}
        />
      ) : null}

      {creating && sessionId ? (
        <CreateRoutineDialog
          fallbackFocusRef={createTriggerRef}
          pending={mutation.isPending}
          error={mutation.error ? userVisibleErrorMessage(mutation.error, t("agents:createRoutineFailed")) : undefined}
          onClose={() => {
            setCreating(false);
            mutation.reset();
          }}
          onCreate={(action) => mutation.mutateAsync({ sessionId, action })}
        />
      ) : null}
    </div>
  );
}

function CreateRoutineDialog({
  fallbackFocusRef,
  pending,
  error,
  onClose,
  onCreate,
}: {
  fallbackFocusRef: RefObject<HTMLElement | null>;
  pending: boolean;
  error?: string;
  onClose: () => void;
  onCreate: (action: AppProtocol.AutomationAction) => Promise<unknown>;
}) {
  const { t } = useTranslation(["agents", "automation", "common"]);
  const returnFocus = useDialogFocusReturn(fallbackFocusRef);
  const [kind, setKind] = useState<AppProtocol.AutomationMode>("goal");
  const [prompt, setPrompt] = useState("");
  const [tokenBudget, setTokenBudget] = useState("");
  const [scheduleMode, setScheduleMode] = useState<"modelDecided" | "fixedInterval">("modelDecided");
  const [minutes, setMinutes] = useState("5");

  const parsedBudget = tokenBudget.trim() === "" ? null : Number(tokenBudget.trim());
  const validBudget = kind !== "goal" || parsedBudget === null || (Number.isInteger(parsedBudget) && parsedBudget >= 1);
  const parsedMinutes = Number(minutes);
  const validInterval = kind !== "loop" || scheduleMode !== "fixedInterval" || (Number.isInteger(parsedMinutes) && parsedMinutes >= 1 && parsedMinutes <= MAX_U32);
  const canSubmit = Boolean(prompt.trim()) && validBudget && validInterval && !pending;

  const submit = async () => {
    if (!canSubmit) return;
    const action: AppProtocol.AutomationAction = kind === "goal"
      ? { target: "goal", action: { type: "create", objective: prompt.trim(), tokenBudget: parsedBudget } }
      : {
          target: "loop",
          action: {
            type: "create",
            prompt: prompt.trim(),
            schedule: scheduleMode === "fixedInterval" ? { type: "fixedInterval", minutes: parsedMinutes } : { type: "modelDecided" },
          },
        };
    try {
      await onCreate(action);
      onClose();
    } catch {
      /* The owning mutation renders the typed error. */
    }
  };

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
      <DialogContent onCloseAutoFocus={returnFocus} className="max-w-lg p-6">
        <DialogTitle className="text-base font-medium text-ink">{t("agents:newRoutine")}</DialogTitle>
        <DialogDescription className="mt-2 text-xs leading-5 text-muted">
          {t("agents:noRoutinesHint")}
        </DialogDescription>
        <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
          <label className="block text-xs text-muted">
            {t("agents:routineType")}
            <select
              className="form-control-focus mt-2 w-full rounded-lg border border-border bg-card px-3 py-2 text-sm text-ink"
              value={kind}
              onChange={(event) => setKind(event.target.value as AppProtocol.AutomationMode)}
              disabled={pending}
            >
              <option value="goal">Goal</option>
              <option value="loop">Loop</option>
            </select>
          </label>
          <label className="block text-xs text-muted">
            {t("automation:prompt")}
            <textarea
              autoFocus
              className="form-control-focus mt-2 min-h-28 w-full resize-y rounded-xl border border-border bg-background px-3 py-2 text-sm text-ink"
              value={prompt}
              onChange={(event) => setPrompt(event.target.value)}
              disabled={pending}
            />
          </label>
          {kind === "goal" ? (
            <label className="block text-xs text-muted">
              {t("agents:tokenBudget")}
              <input
                className="form-control-focus mt-2 w-full rounded-lg border border-border bg-card px-3 py-2 text-sm text-ink"
                type="number"
                min="1"
                step="1"
                placeholder={t("agents:tokenBudgetPlaceholder")}
                value={tokenBudget}
                onChange={(event) => setTokenBudget(event.target.value)}
                disabled={pending}
              />
            </label>
          ) : (
            <div className="flex flex-wrap items-end gap-3">
              <label className="flex-1 text-xs text-muted">
                {t("automation:schedule")}
                <select
                  className="form-control-focus mt-2 w-full rounded-lg border border-border bg-card px-3 py-2 text-sm text-ink"
                  value={scheduleMode}
                  onChange={(event) => setScheduleMode(event.target.value as typeof scheduleMode)}
                  disabled={pending}
                >
                  <option value="modelDecided">{t("automation:modelDecided")}</option>
                  <option value="fixedInterval">{t("automation:fixedInterval")}</option>
                </select>
              </label>
              {scheduleMode === "fixedInterval" ? (
                <label className="text-xs text-muted">
                  {t("automation:minutes")}
                  <input
                    className="form-control-focus mt-2 block w-24 rounded-lg border border-border bg-card px-3 py-2 text-sm text-ink"
                    type="number"
                    min="1"
                    max={MAX_U32}
                    step="1"
                    required
                    value={minutes}
                    onChange={(event) => setMinutes(event.target.value)}
                    disabled={pending}
                  />
                </label>
              ) : null}
            </div>
          )}
          {error ? <p role="alert" className="text-xs text-danger">{error}</p> : null}
          <div className="flex justify-end gap-2">
            <button
              className="rounded-lg px-3 py-2 text-sm text-muted hover:bg-hover"
              disabled={pending}
              type="button"
              onClick={onClose}
            >
              {t("common:cancel")}
            </button>
            <button
              className="rounded-lg bg-ink px-3 py-2 text-sm text-card disabled:opacity-40"
              disabled={!canSubmit}
              type="submit"
            >
              {t("common:save")}
            </button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
