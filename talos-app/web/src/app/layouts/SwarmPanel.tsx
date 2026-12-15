import { Network } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSessionQuery } from "@/features/chat";
import {
  SwarmApprovalsBar,
  SwarmBoardTab,
  SwarmGraphTab,
  SwarmMembersTab,
  SwarmOverviewTab,
  SwarmStartForm,
  isLiveSwarmStatus,
  swarmStatusTone,
  useCancelSwarmMutation,
  useConfirmSwarmMutation,
  useSwarmBoardQuery,
  useSwarmDetailQuery,
  useSwarmListQuery,
} from "@/features/swarm";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { Badge } from "@/shared/ui/Badge";

type SwarmTab = "overview" | "board" | "members" | "graph";

export function SwarmPanel({
  sessionId,
  initialSwarmId,
  visible,
}: {
  sessionId: string;
  initialSwarmId?: string;
  visible: boolean;
}) {
  const { t } = useTranslation("swarm");
  const { data: rootSession } = useSessionQuery(sessionId, false, { includeAgentIdentity: true });
  const computerId = rootSession?.nodeId ?? "";
  const listQuery = useSwarmListQuery(sessionId, visible);
  const swarms = listQuery.data?.swarms ?? [];
  const [selectedId, setSelectedId] = useState<string | undefined>(initialSwarmId);
  const [tab, setTab] = useState<SwarmTab>("overview");
  const [inspectedMember, setInspectedMember] = useState<string | null>(null);

  useEffect(() => {
    if (initialSwarmId) setSelectedId(initialSwarmId);
  }, [initialSwarmId]);

  const activeSwarmId =
    (selectedId && swarms.some((entry) => entry.swarmId === selectedId) ? selectedId : undefined) ??
    initialSwarmId ??
    swarms[0]?.swarmId;

  const detailQuery = useSwarmDetailQuery(sessionId, activeSwarmId, visible && Boolean(activeSwarmId));
  const detail = detailQuery.data;
  const live = isLiveSwarmStatus(detail?.swarm.status);
  const latestSeq = detail?.swarm.latestSeq ?? 0;
  const summaryBoard = useSwarmBoardQuery(
    sessionId,
    activeSwarmId,
    { afterSeq: null, beforeSeq: latestSeq > 0 ? latestSeq + 1 : null, limit: 100 },
    { enabled: visible && Boolean(activeSwarmId && detail) && (tab === "overview" || tab === "graph"), live },
  );

  const confirmMutation = useConfirmSwarmMutation(sessionId);
  const cancelMutation = useCancelSwarmMutation(sessionId);

  if (!visible) return null;

  if (!activeSwarmId && !listQuery.isPending) {
    return (
      <SwarmStartForm
        loadError={listQuery.error}
        onStarted={(swarm) => {
          setSelectedId(swarm.swarmId);
          setTab("overview");
        }}
        sessionId={sessionId}
      />
    );
  }

  const tabs: ReadonlyArray<SwarmTab> = ["overview", "board", "members", "graph"];

  return (
    <div className="flex h-full min-h-0 flex-col" data-swarm-panel={activeSwarmId ?? ""}>
      <header className="flex flex-wrap items-center gap-2 border-b border-divider px-4 py-2.5">
        <Network aria-hidden="true" className="shrink-0 text-brand" size={16} />
        {swarms.length > 1 ? (
          <select
            aria-label={t("selectSwarm")}
            className="h-7 min-w-0 max-w-56 flex-1 rounded-md border border-border bg-card px-2 text-xs font-medium text-ink"
            value={activeSwarmId ?? ""}
            onChange={(event) => {
              setSelectedId(event.target.value);
              setInspectedMember(null);
            }}
          >
            {swarms.map((entry) => (
              <option key={entry.swarmId} value={entry.swarmId}>{entry.title}</option>
            ))}
          </select>
        ) : (
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-ink">
            {detail?.swarm.title ?? swarms[0]?.title ?? t("title")}
          </h2>
        )}
        {detail ? (
          <Badge tone={swarmStatusTone(detail.swarm.status)} className="px-2 py-0.5 text-[10px]">
            {t(`status.${detail.swarm.status}`)}
          </Badge>
        ) : null}
      </header>

      {detail ? (
        <SwarmApprovalsBar
          members={detail.members}
          pendingApprovalCount={detail.pendingApprovalCount}
          onResolveMember={(member) => {
            setTab("members");
            setInspectedMember(member.memberName);
          }}
        />
      ) : null}

      <div role="tablist" aria-label={t("title")} className="flex shrink-0 items-center gap-1 border-b border-divider px-3 py-1.5">
        {tabs.map((item) => (
          <button
            key={item}
            type="button"
            role="tab"
            aria-selected={tab === item}
            onClick={() => {
              setTab(item);
              if (item !== "members") setInspectedMember(null);
            }}
            className={cn(
              "rounded-lg px-2.5 py-1 text-xs font-medium transition",
              tab === item ? "bg-selected text-ink" : "text-muted hover:bg-hover hover:text-ink",
            )}
          >
            {t(`tabs.${item}`)}
          </button>
        ))}
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto">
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
            onCancel={() => cancelMutation.mutate({ swarmId: detail.swarm.swarmId })}
            onConfirm={() => confirmMutation.mutate(detail.swarm.swarmId)}
            swarm={detail.swarm}
          />
        ) : tab === "board" ? (
          <SwarmBoardTab
            latestSeq={detail.swarm.latestSeq}
            live={live}
            members={detail.members}
            sessionId={sessionId}
            swarmId={detail.swarm.swarmId}
          />
        ) : tab === "members" ? (
          <SwarmMembersTab
            computerId={computerId}
            inspectedMemberName={inspectedMember}
            members={detail.members}
            onApprovalResolved={() => {
              void detailQuery.refetch();
            }}
            onInspectMember={setInspectedMember}
            sessionId={sessionId}
            swarmId={detail.swarm.swarmId}
          />
        ) : (
          <SwarmGraphTab members={detail.members} posts={summaryBoard.data?.posts ?? []} />
        )}
      </div>
    </div>
  );
}
