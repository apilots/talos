import { useSwarmAvailable } from "../source";
import type { SwarmBoardPost, SwarmMemberInfo } from "../view";
import { AlertTriangle, Check, CheckCircle2, ChevronDown, Circle, Loader2, Network, XCircle } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import {
  isLiveSwarmStatus,
  pickPreferredSwarm,
  useConfirmSwarmMutation,
  useSwarmBoardQuery,
  useSwarmDetailQuery,
  useSwarmListQuery,
} from "../hooks/useSwarmQueries";
import { deriveCompletionSummary, type CompletionItem } from "../swarmOverviewHelpers";
import { shortRev, swarmStatusTone } from "../swarmPresentation";

const EMPTY_MEMBERS: SwarmMemberInfo[] = [];
const EMPTY_POSTS: SwarmBoardPost[] = [];

interface SwarmComposerTodoBarProps {
  sessionId: string;
  onOpenSwarm: (swarmId: string) => void;
}

function TodoStatusIcon({ item }: { item: CompletionItem }) {
  if (item.activityState === "working") {
    return <Loader2 aria-hidden="true" className="shrink-0 animate-spin text-brand" size={13} />;
  }
  if (item.done) {
    return <CheckCircle2 aria-hidden="true" className="shrink-0 text-success" size={13} />;
  }
  if (item.activityState === "pausedApproval" || item.activityState === "pausedQuota") {
    return <AlertTriangle aria-hidden="true" className="shrink-0 text-warning" size={13} />;
  }
  if (item.failedOrBlocked) {
    return <XCircle aria-hidden="true" className="shrink-0 text-danger" size={13} />;
  }
  return <Circle aria-hidden="true" className="shrink-0 text-muted" size={13} />;
}

export function SessionSwarmTodoBar(props: Parameters<typeof ConnectedSessionSwarmTodoBar>[0]) {
  return useSwarmAvailable() ? <ConnectedSessionSwarmTodoBar {...props} /> : null;
}

function ConnectedSessionSwarmTodoBar({ sessionId }: { sessionId: string }) {
  const openWorkspaceWindow = useAppStore((state) => state.openWorkspaceWindow);
  return (
    <SwarmComposerTodoBar
      sessionId={sessionId}
      onOpenSwarm={(swarmId) => openWorkspaceWindow({ kind: "swarm", sessionId, swarmId })}
    />
  );
}

export function SwarmComposerTodoBar({ sessionId, onOpenSwarm }: SwarmComposerTodoBarProps) {
  const { t } = useTranslation("swarm");
  const listQuery = useSwarmListQuery(sessionId, Boolean(sessionId));
  const swarms = listQuery.data?.swarms ?? [];
  const activeSummary = pickPreferredSwarm(swarms);

  const detailQuery = useSwarmDetailQuery(
    sessionId,
    activeSummary?.swarmId,
    Boolean(sessionId && activeSummary?.swarmId),
  );
  const swarm = detailQuery.data?.swarm ?? activeSummary;
  const members = detailQuery.data?.members ?? EMPTY_MEMBERS;
  const live = isLiveSwarmStatus(swarm?.status);
  const latestSeq = swarm?.latestSeq ?? 0;

  const boardQuery = useSwarmBoardQuery(
    sessionId,
    swarm?.swarmId,
    { afterSeq: null, beforeSeq: latestSeq > 0 ? latestSeq + 1 : null, limit: 20 },
    { enabled: Boolean(sessionId && swarm?.swarmId && detailQuery.data), live },
  );
  const boardPosts = boardQuery.data?.posts ?? EMPTY_POSTS;
  const confirmMutation = useConfirmSwarmMutation(sessionId);
  const [toggleState, setToggleState] = useState<{ swarmId: string; open: boolean } | null>(null);

  if (!swarm || detailQuery.error || listQuery.error) return null;

  const summary = deriveCompletionSummary(swarm, members, boardPosts);

  const expanded = toggleState?.swarmId === swarm.swarmId ? toggleState.open : live;
  const runningCount = members.filter((member) => member.activityState === "working").length;
  const needsConfirmation =
    swarm.status === "pendingConfirmation" && !swarm.planConfirmed && Boolean(swarm.planPreview);
  const latestPost = boardPosts.at(-1);

  return (
    <section
      aria-label={swarm.title}
      data-swarm-composer-todo={swarm.swarmId}
      className="mb-2 rounded-2xl border border-border bg-card px-3.5 py-2.5 text-xs text-ink shadow-sm"
    >
      <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1.5">
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={t("composerTodo.toggleList")}
          onClick={() => setToggleState({ swarmId: swarm.swarmId, open: !expanded })}
          className="flex min-w-[min(210px,100%)] max-w-full flex-1 flex-wrap items-center gap-x-2 gap-y-1 overflow-hidden rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
        >
          <span className="flex min-w-0 max-w-full items-center gap-1.5">
            <ChevronDown
              aria-hidden="true"
              size={14}
              className={cn("shrink-0 text-muted transition", expanded ? "rotate-180" : "")}
            />
            <Network aria-hidden="true" className="shrink-0 text-brand" size={14} />
            {swarm.status === "active" ? (
              <span aria-hidden="true" data-swarm-todo-live="true" className="size-2 shrink-0 animate-pulse rounded-full bg-success" />
            ) : null}
            <span className="truncate font-semibold text-ink">{swarm.title}</span>
          </span>
          <span className="flex max-w-full flex-wrap items-center gap-1.5">
            <Badge tone={swarmStatusTone(swarm.status)} className="max-w-full shrink-0 truncate px-1.5 py-0 text-[10px]">
              {t(`status.${swarm.status}`)}
            </Badge>
            {summary.totalCount > 0 ? (
              <span className="shrink-0 font-mono text-[11px] text-muted tabular-nums">
                {t("overview.completionSummary", { done: summary.doneCount, total: summary.totalCount })}
              </span>
            ) : null}
            {runningCount > 0 ? (
              <span className="shrink-0 font-mono text-[11px] text-success tabular-nums">
                {t("composerTodo.running", { count: runningCount })}
              </span>
            ) : null}
          </span>
        </button>

        <div className="ml-auto flex shrink-0 flex-wrap items-center justify-end gap-1.5">
          {needsConfirmation ? (
            <Button
              type="button"
              variant="primary"
              className="h-7 px-2.5 py-0 text-[11px]"
              disabled={confirmMutation.isPending}
              onClick={() => confirmMutation.mutate({ swarmId: swarm.swarmId, revision: swarm.revision, expectedRevision: swarm.expectedRevision })}
            >
              <Check aria-hidden="true" size={12} />
              {confirmMutation.isPending ? t("card.confirming") : t("overview.confirmPlan")}
            </Button>
          ) : null}
          <Button
            type="button"
            variant="secondary"
            className="h-7 px-2.5 py-0 text-[11px]"
            onClick={() => onOpenSwarm(swarm.swarmId)}
          >
            {t("openSwarmArrow")}
          </Button>
        </div>
      </div>

      {confirmMutation.error ? (
        <p role="alert" className="mt-1.5 text-[11px] text-danger">
          {userVisibleErrorMessage(confirmMutation.error, t("errors.actionFailed"))}
        </p>
      ) : null}

      {expanded ? (
        <div className="mt-2 space-y-1 border-t border-divider pt-2">
          {summary.items.length === 0 ? (
            <p className="px-1 text-[11px] text-muted">
              {swarm.objective || t("composerTodo.noTasks")}
            </p>
          ) : (
            <ul className="max-h-40 space-y-1 overflow-y-auto">
              {summary.items.map((item) => {
                const rev = shortRev(item.landedRev);
                return (
                  <li key={item.name}>
                    <button
                      type="button"
                      onClick={() => onOpenSwarm(swarm.swarmId)}
                      className="flex w-full items-center gap-2 rounded-lg px-2 py-1 text-left transition hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                    >
                      <TodoStatusIcon item={item} />
                      <span className="shrink-0 font-mono text-[11px] font-medium text-ink">@{item.name}</span>
                      <Badge className="shrink-0 px-1.5 py-0 text-[10px]">{t(`role.${item.role}`)}</Badge>
                      <span className="min-w-0 flex-1 truncate text-[11px] text-muted">{item.snippet}</span>
                      {rev ? <span className="shrink-0 rounded bg-surface px-1.5 py-0 font-mono text-[10px] text-success">{rev}</span> : null}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          {latestPost ? (
            <p className="truncate px-2 pt-0.5 font-mono text-[10px] text-muted">
              {t("composerTodo.latestPost", {
                seq: latestPost.seq,
                sender: latestPost.sender,
                body: latestPost.body.trim(),
              })}
            </p>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
