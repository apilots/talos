import type { AppProtocol } from "@talos/sdk-browser";
import { AlertTriangle, Check, CheckCircle2, CircleSlash, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { isLiveSwarmStatus } from "../hooks/useSwarmQueries";
import { swarmStatusTone } from "../swarmPresentation";

interface SwarmOverviewTabProps {
  swarm: AppProtocol.SwarmSummary;
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>;
  onConfirm: () => void;
  onCancel: () => void;
  confirming?: boolean;
  cancelling?: boolean;
  actionError?: unknown;
}

export function SwarmOverviewTab({
  swarm,
  boardPosts,
  onConfirm,
  onCancel,
  confirming = false,
  cancelling = false,
  actionError,
}: SwarmOverviewTabProps) {
  const { t } = useTranslation("swarm");
  const plan = swarm.planPreview;
  const needsConfirmation = swarm.status === "pendingConfirmation" && !swarm.planConfirmed;
  const canCancel = isLiveSwarmStatus(swarm.status);
  const costWarning = plan?.costWarning?.trim() || (needsConfirmation ? t("overview.costWarningDefault") : null);
  const summaryPost = [...boardPosts]
    .reverse()
    .find((post) => post.kind === "summary" || post.kind === "cancel" || Boolean(post.evidence));

  return (
    <div className="space-y-4 p-4 text-sm text-ink">
      <section className="rounded-xl border border-border bg-card p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-xs font-medium uppercase tracking-wide text-muted">{t("overview.objective")}</h3>
          <Badge tone={swarmStatusTone(swarm.status)}>{t(`status.${swarm.status}`)}</Badge>
        </div>
        <p className="mt-1.5 whitespace-pre-wrap text-sm leading-6 text-ink">{plan?.objective || swarm.objective}</p>
        <div className="mt-3 flex flex-wrap gap-2 text-xs text-muted">
          <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
            {t("overview.maxConcurrency", { count: plan?.maxConcurrency ?? swarm.maxConcurrency })}
          </span>
          {swarm.budget?.maxTotalTokens ? (
            <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
              {t("overview.budgetTokens", { count: swarm.budget.maxTotalTokens })}
            </span>
          ) : null}
          {swarm.budget?.maxDurationSeconds ? (
            <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
              {t("overview.budgetDuration", { seconds: swarm.budget.maxDurationSeconds })}
            </span>
          ) : null}
        </div>
        {costWarning ? (
          <div role="status" className="mt-3 flex items-start gap-2 rounded-lg border border-warning/30 bg-warning/10 px-3 py-2 text-xs text-warning">
            <AlertTriangle aria-hidden="true" className="mt-0.5 shrink-0" size={14} />
            <span>{costWarning}</span>
          </div>
        ) : null}
        {actionError ? (
          <p role="alert" className="mt-2 text-xs text-danger">
            {userVisibleErrorMessage(actionError, t("errors.actionFailed"))}
          </p>
        ) : null}
        {needsConfirmation || canCancel ? (
          <div className="mt-3 flex flex-wrap gap-2">
            {needsConfirmation ? (
              <Button type="button" variant="primary" className="h-8 px-3 py-1 text-xs" disabled={confirming} onClick={onConfirm}>
                <Check aria-hidden="true" size={13} />
                {confirming ? t("card.confirming") : t("overview.confirmPlan")}
              </Button>
            ) : null}
            {canCancel ? (
              <Button type="button" variant="danger" className="h-8 px-3 py-1 text-xs" disabled={cancelling} onClick={onCancel}>
                <CircleSlash aria-hidden="true" size={13} />
                {cancelling ? t("overview.cancelling") : t("overview.cancelSwarm")}
              </Button>
            ) : null}
          </div>
        ) : null}
      </section>

      <section className="rounded-xl border border-border bg-card p-3.5">
        <h3 className="text-xs font-medium uppercase tracking-wide text-muted">{t("overview.planSplit")}</h3>
        {!plan ? (
          <p className="mt-2 text-xs text-muted">{t("overview.noPlanYet")}</p>
        ) : (
          <div className="mt-2 space-y-3">
            {plan.rationale ? (
              <p className="text-xs leading-5 text-muted">{plan.rationale}</p>
            ) : null}
            {plan.successCriteria.length > 0 ? (
              <div>
                <h4 className="text-xs font-medium text-ink">{t("overview.successCriteria")}</h4>
                <ul className="mt-1 list-disc space-y-1 pl-4 text-xs text-muted">
                  {plan.successCriteria.map((criterion, index) => (
                    <li key={`${index}:${criterion}`}>{criterion}</li>
                  ))}
                </ul>
              </div>
            ) : null}
            <div className="space-y-2">
              {plan.members.map((member) => (
                <div key={member.name} className="rounded-lg border border-divider bg-surface/60 p-2.5 text-xs">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-mono font-medium text-ink">@{member.name}</span>
                    <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${member.role}`)}</Badge>
                    <Badge className="px-1.5 py-0 text-[10px]">{t(`workspace.${member.workspaceMode}`)}</Badge>
                  </div>
                  <p className="mt-1 text-muted">{member.responsibility}</p>
                  {member.ownedPaths.length > 0 ? (
                    <p className="mt-1 font-mono text-[11px] text-muted">
                      {t("overview.ownedPaths")}: {member.ownedPaths.join(", ")}
                    </p>
                  ) : null}
                  {member.exclusions.length > 0 ? (
                    <p className="mt-0.5 font-mono text-[11px] text-muted">
                      {t("overview.exclusions")}: {member.exclusions.join(", ")}
                    </p>
                  ) : null}
                </div>
              ))}
            </div>
          </div>
        )}
      </section>

      {summaryPost ? (
        <section className="rounded-xl border border-border bg-card p-3.5">
          <h3 className="text-xs font-medium uppercase tracking-wide text-muted">{t("overview.finalReport")}</h3>
          <p className="mt-2 whitespace-pre-wrap text-xs leading-5 text-ink">{summaryPost.body}</p>
          {summaryPost.evidence ? <EvidenceSummary evidence={summaryPost.evidence} /> : null}
        </section>
      ) : null}
    </div>
  );
}

function EvidenceSummary({ evidence }: { evidence: AppProtocol.SwarmEvidence }) {
  const { t } = useTranslation("swarm");
  const passed = evidence.checks.filter((check) => check.passed).length;
  return (
    <div className="mt-3 space-y-2 border-t border-divider pt-2.5 text-xs">
      {evidence.checks.length > 0 ? (
        <div className="space-y-1">
          <p className="font-medium text-ink">
            {t("overview.checksPassed", { passed, total: evidence.checks.length })}
          </p>
          {evidence.checks.map((check) => (
            <div key={check.command} className="flex items-center gap-1.5 font-mono text-[11px]">
              {check.passed ? (
                <CheckCircle2 aria-hidden="true" className="shrink-0 text-success" size={12} />
              ) : (
                <XCircle aria-hidden="true" className="shrink-0 text-danger" size={12} />
              )}
              <span className="truncate">{check.command}</span>
            </div>
          ))}
        </div>
      ) : null}
      {evidence.landing ? (
        <p className="text-muted">
          {t("overview.landingStats", {
            files: evidence.landing.filesChanged,
            ins: evidence.landing.insertions,
            del: evidence.landing.deletions,
          })}
        </p>
      ) : null}
      {evidence.skippedChecks.length > 0 ? (
        <p className="text-warning">{t("overview.skippedChecks")}: {evidence.skippedChecks.join(", ")}</p>
      ) : null}
      {evidence.openBlockers.length > 0 ? (
        <p className="text-danger">{t("overview.openBlockers")}: {evidence.openBlockers.join(", ")}</p>
      ) : null}
      {evidence.totalTokens != null ? (
        <p className="tabular-nums text-muted">{t("overview.totalTokens", { count: evidence.totalTokens })}</p>
      ) : null}
    </div>
  );
}
