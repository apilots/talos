import type { SwarmBoardPost, SwarmMemberInfo, SwarmSummary } from "../view";
import type { AppProtocol } from "@talos/sdk-browser";
import { AlertTriangle, Check, CircleSlash } from "lucide-react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { isLiveSwarmStatus } from "../hooks/useSwarmQueries";
import {
  deriveCompletionSummary,
  deriveRunningMembers,
  deriveThreadGroups,
} from "../swarmOverviewHelpers";
import { swarmStatusTone } from "../swarmPresentation";
import { SwarmEvidenceSummary } from "./SwarmEvidenceSummary";
import { SwarmOverviewCompletion } from "./SwarmOverviewCompletion";
import { SwarmOverviewRunning } from "./SwarmOverviewRunning";
import { SwarmOverviewTeamStrip } from "./SwarmOverviewTeamStrip";
import { SwarmOverviewThreads } from "./SwarmOverviewThreads";
import { SwarmResumeForm } from "./SwarmResumeForm";

interface SwarmOverviewTabProps {
  sessionId?: string;
  swarm: SwarmSummary;
  members: ReadonlyArray<SwarmMemberInfo>;
  rootSession?: AppProtocol.SessionInfo;
  boardPosts: ReadonlyArray<SwarmBoardPost>;
  onConfirm: () => void;
  onCancel: () => void;
  onJumpToMember?: (memberName: string) => void;
  onJumpToBoard?: (seq?: number) => void;
  onOpenAllMembers?: () => void;
  onOpenMemberDetail?: (memberName: string) => void;
  confirming?: boolean;
  cancelling?: boolean;
  actionError?: unknown;
}

export function SwarmOverviewTab({
  sessionId,
  swarm,
  members,
  rootSession,
  boardPosts,
  onConfirm,
  onCancel,
  onJumpToMember,
  onJumpToBoard,
  onOpenAllMembers,
  onOpenMemberDetail,
  confirming = false,
  cancelling = false,
  actionError,
}: SwarmOverviewTabProps) {
  const { t } = useTranslation("swarm");
  const plan = swarm.planPreview;
  const needsConfirmation = swarm.status === "pendingConfirmation" && !swarm.planConfirmed;
  const canCancel = isLiveSwarmStatus(swarm.status) && swarm.status !== "cancelling";
  const costWarning = plan?.costWarning?.trim() || (needsConfirmation ? t("overview.costWarningDefault") : null);
  const terminal = swarm.status === "completed" || swarm.status === "failed" || swarm.status === "cancelled";
  const summaryPost = terminal
    ? [...boardPosts].reverse().find((post) => post.kind === "summary")
    : undefined;

  const runningItems = useMemo(
    () => deriveRunningMembers(swarm, members, boardPosts),
    [swarm, members, boardPosts],
  );
  const completionSummary = useMemo(
    () => deriveCompletionSummary(swarm, members, boardPosts),
    [swarm, members, boardPosts],
  );
  const threadGroups = useMemo(
    () => deriveThreadGroups(swarm, members, boardPosts, rootSession),
    [swarm, members, boardPosts, rootSession],
  );

  return (
    <div className="space-y-4 p-4 text-sm text-ink">
      <section className="rounded-xl border border-border bg-card p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-xs font-medium uppercase tracking-wide text-muted">{t("overview.objective")}</h3>
          <Badge tone={swarmStatusTone(swarm.status)}>{t(`status.${swarm.status}`)}</Badge>
        </div>
        <p className="mt-1.5 whitespace-pre-wrap text-sm leading-6 text-ink">{plan?.objective || swarm.objective}</p>
        <div className="mt-3 flex flex-wrap gap-2 text-xs text-muted">
          {swarm.maxConcurrency && <span className="rounded-md bg-surface px-2 py-0.5 tabular-nums">
            {t("overview.maxConcurrency", { count: plan?.maxConcurrency ?? swarm.maxConcurrency })}
          </span>}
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
              <Button type="button" variant="primary" className="h-8 px-3 py-1 text-xs" disabled={confirming || cancelling || !plan} onClick={onConfirm}>
                <Check aria-hidden="true" size={13} />
                {confirming ? t("card.confirming") : t("overview.confirmPlan")}
              </Button>
            ) : null}
            {canCancel ? (
              <Button type="button" variant="danger" className="h-8 px-3 py-1 text-xs" disabled={confirming || cancelling} onClick={onCancel}>
                <CircleSlash aria-hidden="true" size={13} />
                {cancelling ? t("overview.cancelling") : t("overview.cancelSwarm")}
              </Button>
            ) : null}
          </div>
        ) : null}
      </section>

      {sessionId && terminal && swarm.projection !== "task" ? (
        <SwarmResumeForm members={members} sessionId={sessionId} swarm={swarm} />
      ) : null}

      {(runningItems.length > 0 || swarm.projection !== "task") && (
        <SwarmOverviewRunning items={runningItems} onJumpToBoard={onJumpToBoard} onJumpToMember={onJumpToMember} />
      )}
      <SwarmOverviewCompletion onJumpToMember={onJumpToMember} summary={completionSummary} />
      {swarm.projection !== "task" && <SwarmOverviewThreads groups={threadGroups} onJumpToBoard={onJumpToBoard} onJumpToMember={onJumpToMember} />}

      <section className="rounded-xl border border-border bg-card p-3.5">
        <h3 className="text-xs font-medium uppercase tracking-wide text-muted">{t("overview.planSplit")}</h3>
        {!plan ? (
          <p className="mt-2 text-xs text-muted">{t("overview.noPlanYet")}</p>
        ) : (
          <div className="mt-2 space-y-3">
            {plan.rationale ? <p className="text-xs leading-5 text-muted">{plan.rationale}</p> : null}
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
                <div key={member.memberId ?? member.name} className="rounded-lg border border-divider bg-surface/60 p-2.5 text-xs">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-mono font-medium text-ink">@{member.name}</span>
                    <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${member.role}`)}</Badge>
                    {member.workspaceMode && <Badge className="px-1.5 py-0 text-[10px]">{t(`workspace.${member.workspaceMode}`)}</Badge>}
                  </div>
                  <p className="mt-1 text-muted">{member.responsibility}</p>
                  {member.dependsOn?.length ? <p className="mt-1 text-muted">
                    {t("dependsOn")}: {member.dependsOn.map(id => plan.members.find(item => item.memberId === id)?.name ?? id).join(", ")}
                  </p> : null}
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
          {summaryPost.evidence ? <SwarmEvidenceSummary evidence={summaryPost.evidence} /> : null}
        </section>
      ) : null}

      <SwarmOverviewTeamStrip
        members={members}
        onOpenAllMembers={onOpenAllMembers}
        onOpenMemberDetail={onOpenMemberDetail}
        rootSession={rootSession}
        swarm={swarm}
      />
    </div>
  );
}
