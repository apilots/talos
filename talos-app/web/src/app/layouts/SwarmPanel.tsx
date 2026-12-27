import { useSwarmAvailable } from "@/features/swarm";
import { Network } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useSessionQuery } from "@/features/chat";
import {
  SwarmApprovalsBar,
  SwarmBoardTab,
  SwarmGraphTab,
  SwarmMembersTab,
  SwarmOverviewTab,
  SwarmStartForm,
  countActiveRosterMembers,
  isLiveSwarmStatus,
  pickPreferredSwarm,
  swarmStatusTone,
  useCancelSwarmMutation,
  useConfirmSwarmMutation,
  useSwarmBoardQuery,
  useSwarmDetailQuery,
  useSwarmListQuery,
} from "@/features/swarm";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { Select } from "@/shared/ui/Select";

type SwarmTab = "overview" | "board" | "members" | "graph";

export function SwarmPanel(props: Parameters<typeof ConnectedSwarmPanel>[0]) {
  return useSwarmAvailable() ? <ConnectedSwarmPanel {...props} /> : null;
}

function ConnectedSwarmPanel({
  sessionId,
  initialSwarmId,
  visible,
}: {
  sessionId: string;
  initialSwarmId?: string;
  visible: boolean;
}) {
  const { t } = useTranslation("swarm");
  const { data: rootSession } = useSessionQuery(sessionId, visible);
  const computerId = rootSession?.nodeId ?? "";
  const listQuery = useSwarmListQuery(sessionId, visible);
  const swarms = listQuery.data?.swarms ?? [];
  const swarmWindow = useAppStore((state) =>
    state.workspaceOwner?.context.kind === "session" &&
    state.workspaceOwner.context.sessionId === sessionId
      ? state.workspaceWindows.find(
          (win): win is Extract<typeof win, { kind: "swarm" }> =>
            win.kind === "swarm" && win.sessionId === sessionId,
        )
      : undefined,
  );
  const workspaceFocusRevision = useAppStore((state) => state.workspaceFocusRevision);
  const openWorkspaceWindow = useAppStore((state) => state.openWorkspaceWindow);
  const [fallbackSwarmId, setFallbackSwarmId] = useState<string | undefined>(undefined);
  const [creatingFromRevision, setCreatingFromRevision] = useState<number | null>(null);
  const [tab, setTab] = useState<SwarmTab>("overview");
  const [memberView, setMemberView] = useState<{
    swarmId: string | undefined;
    inspected: string | null;
    focused: string | null;
  }>({ swarmId: undefined, inspected: null, focused: null });
  const [jumpState, setJumpState] = useState<{
    swarmId: string | undefined;
    seq: number;
    nonce: number;
  } | null>(null);

  const selectedId = swarmWindow ? swarmWindow.swarmId : (fallbackSwarmId ?? initialSwarmId);
  const creatingNew = swarmWindow?.create || creatingFromRevision === workspaceFocusRevision;

  const selectSwarm = (swarmId: string) => {
    if (swarmWindow) {
      openWorkspaceWindow({ kind: "swarm", sessionId, swarmId });
    } else {
      setFallbackSwarmId(swarmId);
    }
  };

  const activeSwarmId =
    (selectedId && swarms.some((entry) => entry.swarmId === selectedId) ? selectedId : undefined) ??
    (listQuery.isPending ? selectedId : undefined) ??
    pickPreferredSwarm(swarms)?.swarmId;

  const inspectedMember = memberView.swarmId === activeSwarmId ? memberView.inspected : null;
  const focusedMember = memberView.swarmId === activeSwarmId ? memberView.focused : null;
  const jumpRequest =
    jumpState && jumpState.swarmId === activeSwarmId
      ? { seq: jumpState.seq, nonce: jumpState.nonce }
      : null;

  const detailQuery = useSwarmDetailQuery(sessionId, activeSwarmId, visible && Boolean(activeSwarmId));
  const detail = detailQuery.error ? undefined : detailQuery.data;
  const activeSummary = detail?.swarm ?? swarms.find((entry) => entry.swarmId === activeSwarmId);
  const live = isLiveSwarmStatus(activeSummary?.status);
  const hasAnyLiveSwarm = live || swarms.some((entry) => isLiveSwarmStatus(entry.status));
  const latestSeq = detail?.swarm.latestSeq ?? 0;
  const summaryBoard = useSwarmBoardQuery(
    sessionId,
    activeSwarmId,
    { afterSeq: null, beforeSeq: latestSeq > 0 ? latestSeq + 1 : null, limit: activeSummary?.projection === "task" ? 50 : 100 },
    { enabled: visible && Boolean(activeSwarmId && detail) && (tab === "overview" || tab === "graph"), live },
  );

  const confirmMutation = useConfirmSwarmMutation(sessionId);
  const cancelMutation = useCancelSwarmMutation(sessionId);

  if (!visible) return null;

  if (creatingNew || (!activeSwarmId && !listQuery.isPending)) {
    return (
      <SwarmStartForm
        loadError={listQuery.error}
        onCancel={swarms.length > 0 ? () => {
          setCreatingFromRevision(null);
          if (swarmWindow?.create && activeSwarmId) selectSwarm(activeSwarmId);
        } : undefined}
        onStarted={(swarm) => {
          setCreatingFromRevision(null);
          selectSwarm(swarm.swarmId);
          setTab("overview");
        }}
        sessionId={sessionId}
      />
    );
  }

  const tabs: ReadonlyArray<SwarmTab> = activeSummary?.projection === "task"
    ? ["overview", "board", "members"] : ["overview", "board", "members", "graph"];
  const tabCount = (item: SwarmTab): number | null => {
    if (!detail) return null;
    if (item === "board") return detail.swarm.latestSeq;
    if (item === "members") return countActiveRosterMembers(detail.members);
    return null;
  };

  const jumpToMember = (memberName: string) => {
    setTab("members");
    setMemberView({ swarmId: activeSwarmId, inspected: null, focused: memberName });
  };

  const openAllMembers = () => {
    setTab("members");
    setMemberView({ swarmId: activeSwarmId, inspected: null, focused: null });
  };

  const openMemberDetail = (memberName: string) => {
    setTab("members");
    setMemberView({ swarmId: activeSwarmId, inspected: memberName, focused: null });
  };

  const jumpToBoard = (seq?: number) => {
    setTab("board");
    setMemberView({ swarmId: activeSwarmId, inspected: null, focused: null });
    setJumpState((prev) =>
      seq && seq > 0
        ? { swarmId: activeSwarmId, seq, nonce: (prev?.nonce ?? 0) + 1 }
        : null,
    );
  };

  return (
    <div className="flex h-full min-h-0 flex-col" data-swarm-panel={activeSwarmId ?? ""}>
      <header className="flex flex-wrap items-center gap-2 border-b border-divider px-4 py-2.5">
        <Network aria-hidden="true" className="shrink-0 text-brand" size={16} />
        {swarms.length > 1 ? (
          <Select
            aria-label={t("selectSwarm")}
            className="h-7 min-w-0 max-w-56 flex-1 rounded-md px-2 text-xs font-medium"
            options={swarms.map((entry) => ({ value: entry.swarmId, label: entry.title }))}
            value={activeSwarmId ?? ""}
            onValueChange={(value) => {
              selectSwarm(value);
              setMemberView({ swarmId: value, inspected: null, focused: null });
              setJumpState(null);
            }}
          />
        ) : (
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-ink">
            {detail?.swarm.title ?? swarms[0]?.title ?? t("title")}
          </h2>
        )}
        {detail?.swarm.status === "active" ? (
          <span
            data-swarm-live-pill="true"
            className="inline-flex items-center gap-1 rounded-full bg-success/15 px-2 py-0.5 text-[10px] font-semibold text-success"
          >
            <span aria-hidden="true">●</span>
            <span>{t("header.live")}</span>
          </span>
        ) : null}
        {detail ? (
          <Badge tone={swarmStatusTone(detail.swarm.status)} className="px-2 py-0.5 text-[10px]">
            {t(`status.${detail.swarm.status}`)}
          </Badge>
        ) : null}
        {swarms.length > 0 && !hasAnyLiveSwarm ? (
          <Button
            type="button"
            variant="ghost"
            className="h-7 shrink-0 px-2 text-xs"
            onClick={() => setCreatingFromRevision(workspaceFocusRevision)}
          >
            {t("header.newSwarm")}
          </Button>
        ) : null}
      </header>

      {detail ? (
        <SwarmApprovalsBar
          members={detail.members}
          pendingApprovalCount={detail.pendingApprovalCount}
          onResolveMember={(member) => openMemberDetail(member.memberName)}
        />
      ) : null}

      <div role="tablist" aria-label={t("title")} className="flex shrink-0 items-center gap-1 border-b border-divider px-3 py-1.5">
        {tabs.map((item) => {
          const count = tabCount(item);
          return (
            <button
              key={item}
              type="button"
              role="tab"
              aria-selected={tab === item}
              onClick={() => {
                setTab(item);
                if (item !== "members") {
                  setMemberView({ swarmId: activeSwarmId, inspected: null, focused: null });
                }
              }}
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

      <div key={JSON.stringify([activeSwarmId, detail?.swarm.expectedRevision ?? detail?.swarm.revision])} className="min-h-0 flex-1 overflow-y-auto">
        {detailQuery.error ? (
          <div className="p-4 text-xs text-danger" role="alert">
            {userVisibleErrorMessage(detailQuery.error, t("errors.loadFailed"))}
          </div>
        ) : !detail ? (
          <p className="p-4 text-xs text-muted">{t("common:loading")}</p>
        ) : tab === "overview" ? (
          <SwarmOverviewTab
            actionError={confirmMutation.error ?? cancelMutation.error}
            boardPosts={summaryBoard.data?.posts ?? []}
            cancelling={cancelMutation.isPending}
            confirming={confirmMutation.isPending}
            members={detail.members}
            onCancel={() => cancelMutation.mutate({ swarmId: detail.swarm.swarmId, revision: detail.swarm.revision, expectedRevision: detail.swarm.expectedRevision })}
            onConfirm={() => confirmMutation.mutate({ swarmId: detail.swarm.swarmId, revision: detail.swarm.revision, expectedRevision: detail.swarm.expectedRevision })}
            onJumpToBoard={jumpToBoard}
            onJumpToMember={jumpToMember}
            onOpenAllMembers={openAllMembers}
            onOpenMemberDetail={detail.swarm.projection === "task" ? jumpToMember : openMemberDetail}
            rootSession={rootSession}
            sessionId={sessionId}
            swarm={detail.swarm}
          />
        ) : tab === "board" ? (
          <SwarmBoardTab
            jumpRequest={jumpRequest}
            latestSeq={detail.swarm.latestSeq}
            live={live}
            members={detail.members}
            onFocusMember={jumpToMember}
            sessionId={sessionId}
            swarmId={detail.swarm.swarmId}
          />
        ) : tab === "members" ? (
          <SwarmMembersTab
            computerId={computerId}
            focusedMemberName={focusedMember}
            inspectedMemberName={inspectedMember}
            members={detail.members}
            onApprovalResolved={() => {
              void detailQuery.refetch();
            }}
            onInspectMember={(memberName) =>
              setMemberView({ swarmId: activeSwarmId, inspected: memberName, focused: null })
            }
            onJumpToBoardSeq={jumpToBoard}
            rootSession={rootSession}
            sessionId={sessionId}
            swarm={detail.swarm}
            swarmId={detail.swarm.swarmId}
          />
        ) : (
          <SwarmGraphTab hasMore={summaryBoard.data?.hasMore} members={detail.members} posts={summaryBoard.data?.posts ?? []} />
        )}
      </div>
    </div>
  );
}
