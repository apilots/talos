import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-browser";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/shared/ui/Dialog";
import { taskPrompt, type AutomationTask } from "./model";

const MAX_U32 = 4_294_967_295;

export function AutomationEditDialog({ task, pending, error, onClose, onSave, fallbackFocusRef }: {
  fallbackFocusRef?: RefObject<HTMLElement | null>;
  task: AutomationTask | undefined;
  pending: boolean;
  error?: string;
  onClose: () => void;
  onSave: (action: AppProtocol.AutomationAction) => Promise<unknown>;
}) {
  const { t } = useTranslation(["automation", "agents", "common"]);
  const returnFocus = useDialogFocusReturn(fallbackFocusRef);
  const [kind, setKind] = useState<AppProtocol.AutomationMode>(task?.type ?? "goal");
  const [prompt, setPrompt] = useState(() => task ? taskPrompt(task) : "");
  const [tokenBudget, setTokenBudget] = useState("");
  const initialSchedule = task?.type === "loop" ? task.value.schedule : undefined;
  const [scheduleMode, setScheduleMode] = useState(initialSchedule?.type ?? "modelDecided");
  const [minutes, setMinutes] = useState(initialSchedule?.type === "fixedInterval" ? String(initialSchedule.minutes) : "5");

  const budget = tokenBudget.trim() === "" ? null : Number(tokenBudget);
  const validBudget = kind !== "goal" || budget === null || (Number.isInteger(budget) && budget >= 1);
  const interval = Number(minutes);
  const validInterval = kind !== "loop" || scheduleMode !== "fixedInterval" ||
    (Number.isInteger(interval) && interval >= 1 && interval <= MAX_U32);
  const text = prompt.trim();
  const canSubmit = Boolean(text) && validBudget && validInterval && !pending;

  const submit = async () => {
    if (!canSubmit) return;
    const schedule: AppProtocol.LoopSchedule = scheduleMode === "fixedInterval"
      ? { type: "fixedInterval", minutes: interval }
      : { type: "modelDecided" };
    let action: AppProtocol.AutomationAction;
    if (!task) {
      action = kind === "goal"
        ? { target: "goal", action: { type: "create", objective: text, tokenBudget: budget } }
        : { target: "loop", action: { type: "create", prompt: text, schedule } };
    } else if (task.type === "goal") {
      action = {
        target: "goal",
        action: { type: "edit", goalId: task.value.id, expectedRevision: task.value.objectiveRevision, objective: text },
      };
    } else {
      action = {
        target: "loop",
        action: { type: "edit", loopId: task.value.id, expectedRevision: task.value.configRevision, prompt: text, schedule },
      };
    }
    try {
      await onSave(action);
      onClose();
    } catch {
      /* The owning mutation renders the typed error. */
    }
  };

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
      <DialogContent onCloseAutoFocus={returnFocus} className="max-w-lg p-6">
        <DialogTitle className="text-base font-medium text-ink">
          {task ? t("automation:editTitle", { mode: task.type === "goal" ? "Goal" : "Loop" }) : t("agents:newRoutine")}
        </DialogTitle>
        <DialogDescription className="mt-2 text-xs leading-5 text-muted">
          {task ? t(task.type === "goal" ? "automation:goalEditHint" : "automation:loopEditHint") : t("agents:noRoutinesHint")}
        </DialogDescription>
        <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
          {!task ? (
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
          ) : null}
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
          {!task && kind === "goal" ? (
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
          ) : null}
          {kind === "loop" ? (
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
          ) : null}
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
