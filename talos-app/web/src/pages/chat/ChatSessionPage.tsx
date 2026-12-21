import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { SessionTracingPanel, TraceTabs } from "@/features/tracing";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useEffect, useRef, useState } from "react";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";

import {
  ChatComposer, SessionClearConfirmationDialog, UserActionDock,
  isModelNotConfigured, sessionReadErrorMessage,
  useChatSession, useConversationBlocks, useModelsQuery, useProjectsView,
  useSessionQuery, useSubmitUserActionMutation,
} from "@/features/chat";
import { TaloConsole, type TaloConsoleActionRequest, useComputer, useLocalComputer, useManagedWorkerStatus, useProductScope } from "@/features/computers";
import { useAppStore } from "@/shared/store/app-store";
import { sessionMessageSendPolicyOptions } from "@/shared/api/session-message-send-policy";
import { isDesktopRuntime } from "@/shared/api/desktop-client";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { AttachmentSessionContext } from "@/shared/api/attachment-session";
import { composerColumn, conversationInsets } from "./conversation-layout";
import { ForkTurnAction } from "./ForkTurnAction";
import { ChatSessionErrorPanel } from "./ChatSessionStatusPanels";
import { ChatSessionTimeline } from "./ChatSessionTimeline";
import { ChatTurnNavigation } from "./ChatTurnNavigation";
import { useChatSessionAutoScroll } from "./useChatSessionAutoScroll";
import { useChatSessionComposer } from "./useChatSessionComposer";
import { useSessionWorktree } from "./useSessionWorktree";
import { sessionRouteComputer } from "@/shared/api/session-route";

export function ChatSessionPage() {
  const sessionId = useParams().sessionId ?? "";
  const [search] = useSearchParams();
  return <ChatSessionContent key={JSON.stringify([sessionId, search.get("computerId")])} sessionId={sessionId} />;
}

export function ChatSessionContent({ sessionId, talo, agentRef, executionAvailable = true, composerPlaceholder }: {
  agentRef?: AppProtocol.AgentRef;
  composerPlaceholder?: string;
  executionAvailable?: boolean;
  sessionId: string;
  talo?: AppProtocol.ManagedWorkerInfo;
}) {
  const { t } = useTranslation(["tracing", "errors", "common"]);
  const [view, setView] = useState<"conversation" | "tracing">("conversation");
  const [tracingOpened, setTracingOpened] = useState(false);
  const [taloAction, setTaloAction] = useState<TaloConsoleActionRequest | null>(null);
  const triggerTaloAction = (kind: "models" | "files") =>
    setTaloAction((previous) => ({ id: (previous?.id ?? 0) + 1, kind }));
  const changeView = (next: "conversation" | "tracing") => {
    if (next === "tracing") setTracingOpened(true);
    setView(next);
  };
  const navigate = useNavigate();
  const sessionQuery = useSessionQuery(sessionId, true, { includeAgentIdentity: true });
  const session = sessionQuery.data;
  const missingSession = !session && sessionQuery.error instanceof TalosApiError &&
    sessionQuery.error.code === AppProtocol.ErrorCode.ResourceNotFound;
  const scope = useProductScope();
  const selectComputer = useAppStore((state) => state.selectComputer);
  const { data: sessionComputer, error: sessionComputerError } = useComputer(session?.nodeId);
  const checkManagedTalo = Boolean(
    !talo && (missingSession || session?.sessionKind === "talo" || sessionComputer?.managedWorkerPhase != null),
  );
  const { status } = useManagedWorkerStatus(checkManagedTalo);
  const instance = talo ?? status.data?.instance;
  const reservedTalo = instance?.conversationSessionId === sessionId ? instance : undefined;
  const firstTaloTurn = Boolean(missingSession && reservedTalo);
  const nodeId = session?.nodeId ?? reservedTalo?.nodeId ?? sessionRouteComputer(sessionId);
  const { data: reservedComputer, error: reservedComputerError } = useComputer(session?.nodeId ? undefined : reservedTalo?.nodeId);
  const computer = session?.nodeId ? sessionComputer : reservedComputer;
  const computerError = session?.nodeId ? sessionComputerError : reservedComputerError;
  const local = useLocalComputer();
  const isLocal = Boolean(nodeId && nodeId === local.nodeId);
  const workerPhase = isLocal ? undefined : reservedTalo?.phase ?? computer?.managedWorkerPhase ?? (instance?.nodeId === nodeId ? instance?.phase : undefined);
  // The cloud directory describes remote availability, not the current Desktop process.
  const ready = isLocal ? local.runtime?.kind === "ready" : workerPhase == null ? computer?.available : workerPhase === "ready";
  const canSend = executionAvailable && Boolean((ready || workerPhase === "sleeping") &&
    ((session && !sessionQuery.error) || firstTaloTurn));
  const isTaloSession = Boolean(talo || reservedTalo || workerPhase != null || session?.sessionKind === "talo");
  useEffect(() => {
    if (isTaloSession || agentRef) return;
    if (session?.nodeId) selectComputer(scope, session.nodeId);
  }, [isTaloSession, session?.nodeId, sessionId, scope, selectComputer, agentRef]);
  const catalogsReady = !isTaloSession || Boolean(ready);
  const catalog = useModelsQuery(
    catalogsReady ? agentRef?.nodeId ?? session?.nodeId ?? reservedTalo?.nodeId ?? "" : "",
    agentRef?.agentId ?? session?.agentId ?? undefined,
  );
  const { data: modelCatalog, refetch: refreshModels, isError: catalogError } = catalog;
  const modelSetupRequired = Boolean(reservedTalo && isModelNotConfigured(catalog.error));
  const computerOffline = computer?.status !== "disabled" &&
    (computerError ? isServiceUnavailable(computerError) : computer?.available === false);
  const stageOfflineAttachments = Boolean(!canSend && isDesktopRuntime() && session?.sessionKind === "standard" &&
    !sessionQuery.error && computerOffline);
  const projectsView = useProjectsView(nodeId, catalogsReady && Boolean(session || reservedTalo));
  const { refetch: refetchProjects } = projectsView;
  useEffect(() => {
    // Another client may have created this Project while the sidebar stayed mounted.
    if (catalogsReady && session?.projectId) void refetchProjects();
  }, [catalogsReady, session?.projectId, session?.nodeId, refetchProjects]);
  const { data: sendPolicy } = useQuery({
    ...sessionMessageSendPolicyOptions(scope, nodeId),
    ...(isTaloSession && { refetchOnWindowFocus: false, refetchOnReconnect: false, retry: false }),
    enabled: Boolean(nodeId && ready),
  });
  const native = Boolean(session?.modelSelection.agentOptions || modelCatalog?.defaultModelSelection.agentOptions);
  const dynamicInput = modelCatalog?.agentCapabilities?.dynamicInput ?? (Boolean(session) && !native);
  // A cached Session does not mean its Worker has finished waking for this visit.
  const observeSession = sessionQuery.isFetchedAfterMount && !sessionQuery.error &&
    (!isTaloSession || workerPhase === "ready");
  const messageCount = observeSession ? session?.messageCount : undefined;
  const chat = useChatSession(sessionId, messageCount, workerPhase, sendPolicy, dynamicInput);
  const streamingSession = useRef<string | null>(null);
  useEffect(() => {
    // Some Agents publish model choices only after their first prompt.
    if (catalogsReady && !chat.isStreaming && streamingSession.current === sessionId && modelCatalog?.agentCapabilities) {
      void refreshModels();
    }
    streamingSession.current = chat.isStreaming ? sessionId : null;
  }, [catalogsReady, chat.isStreaming, sessionId, modelCatalog?.agentCapabilities, refreshModels]);
  const {
    blocks: allBlocks,
    isStreaming,
    isCancelling,
    canRetryResponse,
    retryResponse,
    retryStream,
    showReconnectControls,
    streamConnectionState,
    stopResponse,
    streamError,
    sessionHistoryQuery,
    activeTurnId,
    pendingUserAction,
  } = chat;
  const blocks = useConversationBlocks(sessionId, allBlocks, Boolean(session && !isTaloSession && !agentRef));
  const submitUserAction = useSubmitUserActionMutation(sessionId);
  const sessionHistoryError = sessionHistoryQuery.error;
  const shouldShowMessageList =
    blocks.length > 0 || (!modelSetupRequired && (firstTaloTurn || (sessionHistoryQuery.isSuccess && !sessionHistoryError)));
  const autoScroll = useChatSessionAutoScroll({
    blocks,
    isStreaming,
    sessionId,
    streamError,
    isLoadingOlderHistory: sessionHistoryQuery.isFetchingNextPage,
  });

  const worktreeRecovery = useSessionWorktree(scope, sessionId, Boolean(ready && session?.sessionKind === "standard"));
  const sessionComposer = useChatSessionComposer({
    chat,
    modelCatalog,
    defaultPermissionMode: catalogError ? undefined : modelCatalog?.defaultPermissionMode,
    projectsView,
    session,
    sessionId,
    nodeId,
    managedTalo: isTaloSession,
    observeSession,
    canSend,
    stageOfflineAttachments,
    taloConversation: Boolean(reservedTalo || agentRef),
    onTurnSubmit: autoScroll.followLatest,
  });

  if (!sessionId) {
    void navigate("/");
    return null;
  }

  const content = (
    <div className="flex h-full w-full flex-col overflow-hidden">
      {sessionQuery.error && !firstTaloTurn ? (
        <ChatSessionErrorPanel
          title={sessionReadErrorMessage(sessionQuery.error, t("errors:sessionLoadFailed"))}
          onRetry={() => void sessionQuery.refetch()}
          retrying={sessionQuery.isFetching}
        />
      ) : null}
      {talo || agentRef ? null : <TraceTabs
        className="session-view-tabs"
        label={t("title")}
        value={view}
        onValueChange={changeView}
        tabs={(["conversation", "tracing"] as const).map((tab) => ({
          value: tab,
          id: `session-view-${tab}`,
          controls: `session-panel-${tab}`,
          label: t(tab === "conversation" ? "conversation" : "tab"),
        }))}
      />}
      <div
        id="session-panel-conversation"
        role={talo || agentRef ? undefined : "tabpanel"}
        aria-labelledby={talo || agentRef ? undefined : "session-view-conversation"}
        className={
          view === "conversation" ? `relative flex min-h-0 flex-1 flex-col ${conversationInsets}` : "hidden"
        }
      >
        {workerPhase != null && instance ? (
          <TaloConsole initialInstance={instance} sessionId={sessionId} actionRequest={taloAction} />
        ) : null}
        {!blocks.length && !firstTaloTurn && (sessionQuery.isLoading || (session && sessionHistoryQuery.isLoading)) ? (
          <p role="status" className="px-7 py-3 text-sm text-muted">{t("common:loading")}</p>
        ) : null}
        <ChatSessionTimeline
          blocks={blocks}
          hasOlderHistory={sessionHistoryQuery.hasNextPage}
          isLoadingOlderHistory={sessionHistoryQuery.isFetching}
          olderHistoryError={sessionHistoryQuery.olderPageError}
          onLoadOlderHistory={() => {
            if (sessionHistoryQuery.isFetching || !sessionHistoryQuery.hasNextPage) return;
            autoScroll.preserveHistoryPosition();
            void sessionHistoryQuery.fetchNextPage();
          }}
          renderTurnActions={!agentRef && session?.sessionKind === "standard" && session.modelSelection?.agentOptions == null
            ? (turnId, standalone) => <ForkTurnAction key={turnId} sessionId={sessionId} turnId={turnId} computerId={nodeId} standalone={standalone} />
            : undefined}
          canRetryResponse={canRetryResponse && !modelSetupRequired}
          contentRef={autoScroll.contentRef}
          endRef={autoScroll.endRef}
          isCancelling={isCancelling}
          isReconnecting={streamConnectionState === "reconnecting"}
          onOpenFiles={isTaloSession && instance ? () => triggerTaloAction("files") : undefined}
          onOpenSettings={isTaloSession && instance ? () => triggerTaloAction("models") : undefined}
          taloMode={isTaloSession}
          onRetryResponse={() => {
            autoScroll.followLatest();
            return retryResponse();
          }}
          onRetryStream={retryStream}
          onScroll={autoScroll.handleScroll}
          onStopResponse={stopResponse}
          onRetryHistory={() => {
            if (workerPhase === "sleeping") {
              void sessionQuery.refetch().then(({ isSuccess }) => { if (isSuccess) void sessionHistoryQuery.refetch(); });
            } else void sessionHistoryQuery.refetch();
          }}
          sessionHistoryError={session ? sessionHistoryError : undefined}
          showMessageList={shouldShowMessageList}
          showReconnectControls={showReconnectControls}
          streamError={streamError}
          topClearance={workerPhase != null && Boolean(instance)}
          viewportRef={autoScroll.viewportRef}
        />
        <ChatTurnNavigation blocks={blocks} viewportRef={autoScroll.viewportRef} />
      </div>
      {!talo ? <div
        id="session-panel-tracing"
        role="tabpanel"
        aria-labelledby="session-view-tracing"
        className={
          view === "tracing" ? "flex min-h-0 flex-1 flex-col" : "hidden"
        }
      >
        {tracingOpened ? (
          <SessionTracingPanel
            key={sessionId}
            sessionId={sessionId}
            visible={view === "tracing"}
            history={sessionHistoryQuery.data}
          />
        ) : null}
      </div> : null}
      <div className={view === "conversation" ? `mt-4 shrink-0 ${conversationInsets}` : "hidden"}>
        <div className={composerColumn}>
          <UserActionDock
            action={pendingUserAction}
            disabled={submitUserAction.isPending || pendingUserAction?.state !== "pending"}
            error={
              submitUserAction.error
                ? userVisibleErrorMessage(submitUserAction.error, "Failed to submit the response.")
                : undefined
            }
            onSubmit={(response) => {
              if (!pendingUserAction || !activeTurnId) {
                return;
              }
              submitUserAction.mutate({
                turnId: activeTurnId,
                actionId: pendingUserAction.actionId,
                response,
              });
            }}
          />
          <ChatComposer
            key={JSON.stringify([scope, sessionId])}
            {...sessionComposer.props}
            nativeSlashPassthrough={native}
            worktreeRecovery={worktreeRecovery}
            submitDisabled={modelSetupRequired}
            modelSetupRequired={modelSetupRequired}
            placeholder={composerPlaceholder}
          />
        </div>
      </div>
      <SessionClearConfirmationDialog {...sessionComposer.clearConfirmation} />
    </div>
  );
  const attachmentSessionId = reservedTalo || session || blocks.length > 0 ? sessionId : undefined;
  return <AttachmentSessionContext.Provider value={attachmentSessionId}>{content}</AttachmentSessionContext.Provider>;
}
