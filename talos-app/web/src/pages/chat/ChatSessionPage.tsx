import type { AppProtocol } from "@talos/sdk-browser";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { SessionTracingPanel, TraceTabs } from "@/features/tracing";
import { SessionUserActionDock } from "./SessionUserActionDock";
import { useEffect, useRef, useState } from "react";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";

import {
  ChatComposer, SessionClearConfirmationDialog, UserActionDock,
  sessionReadErrorMessage,
  useChatSession, useConversationBlocks, useModelsQuery, useProjectsView,
  useSessionQuery,
} from "@/features/chat";
import { agentPath } from "@/features/agents";
import { useComputer, useLocalComputer, useProductScope } from "@/features/computers";
import { SessionSwarmTodoBar } from "@/features/swarm";
import { useAppStore } from "@/shared/store/app-store";
import { sessionMessageSendPolicyOptions } from "@/shared/api/session-message-send-policy";
import { isDesktopRuntime } from "@/shared/api/desktop-client";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { AttachmentSessionContext } from "@/shared/api/attachment-session";
import { composerColumn, conversationInsets } from "./conversation-layout";
import { ForkTurnAction } from "./ForkTurnAction";
import { ChatSessionErrorPanel } from "./ChatSessionStatusPanels";
import { ChatSessionTimeline } from "./ChatSessionTimeline";
import { ScrollToBottomButton } from "./ScrollToBottomButton";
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

export function ChatSessionContent({ sessionId, agentRef, delegatedActions, executionAvailable = true, composerPlaceholder }: {
  agentRef?: AppProtocol.AgentRef;
  delegatedActions?: React.ReactNode;
  composerPlaceholder?: string;
  executionAvailable?: boolean;
  sessionId: string;
}) {
  const { t } = useTranslation(["tracing", "errors", "common"]);
  const [view, setView] = useState<"conversation" | "tracing">("conversation");
  const [tracingOpened, setTracingOpened] = useState(false);
  const changeView = (next: "conversation" | "tracing") => {
    if (next === "tracing") setTracingOpened(true);
    setView(next);
  };
  const conversationRef = useRef<HTMLDivElement>(null);
  const conversationRequest = useAppStore(state => state.mainConversationRequest);
  const requestMainConversation = useAppStore(state => state.requestMainConversation);
  useEffect(() => {
    if (conversationRequest?.sessionId !== sessionId) return;
    changeView("conversation");
    const frame = requestAnimationFrame(() => {
      conversationRef.current?.focus({ preventScroll: true });
      requestMainConversation(null);
    });
    return () => cancelAnimationFrame(frame);
  }, [conversationRequest, sessionId, requestMainConversation]);
  const navigate = useNavigate();
  const sessionQuery = useSessionQuery(sessionId, true);
  const session = sessionQuery.data;
  const scope = useProductScope();
  const selectComputer = useAppStore((state) => state.selectComputer);
  const { data: computer, error: computerError } = useComputer(session?.nodeId);
  const nodeId = session?.nodeId ?? sessionRouteComputer(sessionId);
  const local = useLocalComputer();
  const isLocal = Boolean(nodeId && nodeId === local.nodeId);
  // The cloud directory describes remote availability, not the current Desktop process.
  const ready = isLocal ? local.runtime?.kind === "ready" : computer?.available;
  const canSend = executionAvailable && Boolean(ready && session && !sessionQuery.error);
  useEffect(() => {
    if (agentRef) return;
    if (session?.nodeId) selectComputer(scope, session.nodeId);
  }, [session?.nodeId, sessionId, scope, selectComputer, agentRef]);
  const boundAgentId = agentRef?.agentId ?? session?.boundAgentId ?? undefined;
  const catalog = useModelsQuery(
    agentRef?.nodeId ?? session?.nodeId ?? "",
    boundAgentId,
    boundAgentId ? undefined : session?.providerKind,
  );
  const { data: modelCatalog, refetch: refreshModels, isError: catalogError } = catalog;
  const computerOffline = computer?.status !== "disabled" &&
    (computerError ? isServiceUnavailable(computerError) : computer?.available === false);
  const stageOfflineAttachments = Boolean(!canSend && isDesktopRuntime() && session?.sessionKind === "standard" &&
    !sessionQuery.error && computerOffline);
  const projectsView = useProjectsView(nodeId, Boolean(session));
  const { refetch: refetchProjects } = projectsView;
  useEffect(() => {
    // Another client may have created this Project while the sidebar stayed mounted.
    if (session?.projectId) void refetchProjects();
  }, [session?.projectId, session?.nodeId, refetchProjects]);
  const { data: sendPolicy } = useQuery({
    ...sessionMessageSendPolicyOptions(scope, nodeId),
    enabled: Boolean(nodeId && ready),
  });
  const native = Boolean(session?.modelSelection.agentOptions || modelCatalog?.defaultModelSelection.agentOptions);
  const dynamicInput = modelCatalog?.agentCapabilities?.dynamicInput ?? (Boolean(session) && !native);
  const observeSession = sessionQuery.isFetchedAfterMount && !sessionQuery.error;
  const messageCount = observeSession ? session?.messageCount : undefined;
  const chat = useChatSession(sessionId, messageCount, sendPolicy, dynamicInput);
  const streamingSession = useRef<string | null>(null);
  useEffect(() => {
    // Some Agents publish model choices only after their first prompt.
    if (!chat.isStreaming && streamingSession.current === sessionId && modelCatalog?.agentCapabilities) {
      void refreshModels();
    }
    streamingSession.current = chat.isStreaming ? sessionId : null;
  }, [chat.isStreaming, sessionId, modelCatalog?.agentCapabilities, refreshModels]);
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
  const isAgentConversation = Boolean(agentRef || session?.sessionKind === "primary");
  const blocks = useConversationBlocks(sessionId, allBlocks, Boolean(session && !isAgentConversation));
  const sessionHistoryError = sessionHistoryQuery.error;
  const shouldShowMessageList =
    blocks.length > 0 || (sessionHistoryQuery.isSuccess && !sessionHistoryError);
  const autoScroll = useChatSessionAutoScroll({
    blocks,
    isStreaming,
    sessionId,
    streamError,
    isLoadingOlderHistory: sessionHistoryQuery.isFetchingNextPage,
  });

  const { recovery: worktreeRecovery, confirmation, error: worktreeError } = useSessionWorktree(scope, sessionId, Boolean(ready && session?.sessionKind === "standard"));
  const sessionComposer = useChatSessionComposer({
    chat,
    modelCatalog,
    defaultPermissionMode: catalogError ? undefined : modelCatalog?.defaultPermissionMode,
    projectsView,
    session,
    sessionId,
    nodeId,
    observeSession,
    canSend,
    stageOfflineAttachments,
    agentConversation: isAgentConversation,
    onOpenRoutines: isAgentConversation && nodeId && boundAgentId
      ? () => void navigate(agentPath({ nodeId, agentId: boundAgentId }), { state: { tab: "routines" } })
      : undefined,
    onTurnSubmit: autoScroll.followLatest,
  });

  if (!sessionId) {
    void navigate("/");
    return null;
  }

  const content = (
    <div className="flex h-full w-full flex-col overflow-hidden">
      {sessionQuery.error ? (
        <ChatSessionErrorPanel
          title={sessionReadErrorMessage(sessionQuery.error, t("errors:sessionLoadFailed"))}
          onRetry={() => void sessionQuery.refetch()}
          retrying={sessionQuery.isFetching}
        />
      ) : null}
      {isAgentConversation ? null : <TraceTabs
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
        ref={conversationRef}
        tabIndex={-1}
        role={isAgentConversation ? undefined : "tabpanel"}
        aria-labelledby={isAgentConversation ? undefined : "session-view-conversation"}
        className={
          isAgentConversation || view === "conversation" ? `relative flex min-h-0 flex-1 flex-col ${conversationInsets}` : "hidden"
        }
      >
        {!blocks.length && (sessionQuery.isLoading || (session && sessionHistoryQuery.isLoading)) ? (
          <p role="status" className="px-7 py-3 text-sm text-muted">{t("common:loading")}</p>
        ) : null}
        <ChatSessionTimeline
          blocks={blocks}
          presentation={isAgentConversation ? "agent" : "standard"}
          hasOlderHistory={sessionHistoryQuery.hasNextPage}
          isLoadingOlderHistory={sessionHistoryQuery.isFetching}
          olderHistoryError={sessionHistoryQuery.olderPageError}
          onLoadOlderHistory={() => {
            if (sessionHistoryQuery.isFetching || !sessionHistoryQuery.hasNextPage) return;
            autoScroll.preserveHistoryPosition();
            void sessionHistoryQuery.fetchNextPage();
          }}
          renderTurnActions={!agentRef && session?.sessionKind === "standard" && session.modelSelection?.agentOptions == null
            ? (turnId) => <ForkTurnAction key={turnId} sessionId={sessionId} turnId={turnId} computerId={nodeId} />
            : undefined}
          canRetryResponse={canRetryResponse}
          contentRef={autoScroll.contentRef}
          endRef={autoScroll.endRef}
          isCancelling={isCancelling}
          isReconnecting={streamConnectionState === "reconnecting"}
          onRetryResponse={() => {
            autoScroll.followLatest();
            return retryResponse();
          }}
          onRetryStream={retryStream}
          onScroll={autoScroll.handleScroll}
          onStopResponse={stopResponse}
          onRetryHistory={() => void sessionHistoryQuery.refetch()}
          sessionHistoryError={session ? sessionHistoryError : undefined}
          showMessageList={shouldShowMessageList}
          showReconnectControls={showReconnectControls}
          streamError={streamError}
          viewportRef={autoScroll.viewportRef}
        />
        {autoScroll.readingHistory && <ScrollToBottomButton onClick={autoScroll.followLatest} />}
        <ChatTurnNavigation blocks={blocks} viewportRef={autoScroll.viewportRef} />
      </div>
      <div
        id="session-panel-tracing"
        role="tabpanel"
        aria-labelledby="session-view-tracing"
        className={
          view === "tracing" ? "flex min-h-0 flex-1 flex-col" : "hidden"
        }
      >
        {!isAgentConversation && tracingOpened ? (
          <SessionTracingPanel
            key={sessionId}
            sessionId={sessionId}
            visible={view === "tracing"}
            history={sessionHistoryQuery.data}
          />
        ) : null}
      </div>
      <div className={isAgentConversation || view === "conversation" ? `mt-4 shrink-0 ${conversationInsets}` : "hidden"}>
        <div className={composerColumn}>
          {!agentRef && session?.sessionKind === "standard" ? <SessionSwarmTodoBar sessionId={sessionId} /> : null}
          {delegatedActions}
          {worktreeError ? <p className="mb-2 text-xs text-danger" role="alert">{worktreeError}</p> : null}
          {confirmation && !pendingUserAction ? (
            <UserActionDock key={confirmation.action.actionId} permissionBadge="Git" {...confirmation} />
          ) : null}
          <SessionUserActionDock sessionId={sessionId} action={pendingUserAction} turnId={activeTurnId} />
          <ChatComposer
            key={JSON.stringify([scope, sessionId])}
            {...sessionComposer.props}
            modelRefresh={native || (session?.providerKind && session.providerKind !== "kernel") ? catalog.manualRefresh : undefined}
            nativeSlashPassthrough={native}
            worktreeRecovery={worktreeRecovery}
            placeholder={composerPlaceholder}
          />
        </div>
      </div>
      <SessionClearConfirmationDialog {...sessionComposer.clearConfirmation} />
    </div>
  );
  const attachmentSessionId = session || blocks.length > 0 ? sessionId : undefined;
  return <AttachmentSessionContext.Provider value={attachmentSessionId}>{content}</AttachmentSessionContext.Provider>;
}
