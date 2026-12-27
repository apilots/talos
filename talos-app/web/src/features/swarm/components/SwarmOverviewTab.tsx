import type { AppProtocol } from "@talos/sdk-browser";
import { AlertTriangle, Check, CircleSlash } from "lucide-react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { useSwarmMutation } from "../hooks/useSwarmQueries";
import type { SwarmSession } from "../SwarmProvider";
import { isLiveSwarmStatus } from "../swarmPresentation";
import { SwarmMembersTab } from "./SwarmMembersTab";

export function SwarmOverviewTab({ session, task }: { session: SwarmSession; task: AppProtocol.SwarmTaskSnapshot }) {
  const { t } = useTranslation("swarm");
  const mutation = useSwarmMutation(session);
  const { plan, status } = task;
  const needsConfirmation = status === "pendingConfirmation";
  const pending = mutation.isPending && "action" in mutation.variables ? mutation.variables.action : undefined;
  const cancelLabel = status === "cancelling" ? t("overview.retryCancel") : t("overview.cancelSwarm");
  const decide = (action: "confirm" | "cancel") =>
    mutation.mutate({ taskId: task.taskId, expectedRevision: task.revision, action });

  return (
    <div className="space-y-4 p-4 text-sm text-ink">
      <section className="rounded-xl border border-border bg-card p-3.5">
        <h3 className="text-xs font-medium uppercase tracking-wide text-muted">{t("overview.objective")}</h3>
        <p className="mt-1.5 whitespace-pre-wrap leading-6">{task.objective}</p>
        <h4 className="mt-3 text-xs font-medium">{t("overview.successCriteria")}</h4>
        <ul className="mt-1 list-disc space-y-1 pl-4 text-xs text-muted">
          {plan.successCriteria.map((criterion, index) => <li key={index}>{criterion}</li>)}
        </ul>
        {needsConfirmation && (
          <div role="status" className="mt-3 flex items-start gap-2 rounded-lg border border-warning/30 bg-warning/10 px-3 py-2 text-xs text-warning">
            <AlertTriangle aria-hidden="true" className="mt-0.5 shrink-0" size={14} />
            <span>{plan.costWarning}</span>
          </div>
        )}
      </section>
      <section className="rounded-xl border border-border">
        <h3 className="px-4 pt-3 text-xs font-medium uppercase tracking-wide text-muted">{t("overview.planSplit")}</h3>
        <SwarmMembersTab task={task} />
      </section>
      {isLiveSwarmStatus(status) && mutation.error && (
        <p role="alert" className="text-xs text-danger">
          {userVisibleErrorMessage(mutation.error, t("errors.actionFailed"))}
        </p>
      )}
      {isLiveSwarmStatus(status) && (
        <div className="flex flex-wrap gap-2">
          {needsConfirmation && (
            <Button variant="primary" disabled={mutation.isPending} onClick={() => decide("confirm")}>
              <Check aria-hidden="true" size={13} />
              {pending === "confirm" ? t("card.confirming") : t("overview.confirmPlan")}
            </Button>
          )}
          <Button variant="danger" disabled={mutation.isPending} onClick={() => decide("cancel")}>
            <CircleSlash aria-hidden="true" size={13} />
            {pending === "cancel" ? t("overview.cancelling") : cancelLabel}
          </Button>
        </div>
      )}
    </div>
  );
}
