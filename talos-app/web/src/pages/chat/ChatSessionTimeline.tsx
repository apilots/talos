import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useRef, type ComponentProps, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { useAppStore } from "@/shared/store/app-store";
import { MessageList } from "@/widgets/message-list/MessageList";
import { UserActionPanel } from "@/features/chat";
import { SwarmCard } from "@/features/swarm";
import { ChatSessionReconnectPanel } from "./ChatSessionReconnectPanel";
import { ChatSessionErrorPanel, ChatSessionMessageActions } from "./ChatSessionStatusPanels";

interface ChatSessionTimelineProps {
  hasOlderHistory?: boolean;
  isLoadingOlderHistory?: boolean;
  olderHistoryError?: unknown;
  onLoadOlderHistory?: () => void;
  blocks: ComponentProps<typeof MessageList>["blocks"];
  canRetryResponse: boolean;
  contentRef: RefObject<HTMLDivElement | null>;
  endRef: RefObject<HTMLDivElement | null>;
  isCancelling: boolean;
  isReconnecting: boolean;
  renderTurnActions?: ComponentProps<typeof MessageList>["renderTurnActions"];
  pendingUserAction?: ComponentProps<typeof MessageList>["pendingUserAction"];
  userActionDisabled?: boolean;
  userActionError?: string;
  onOpenFiles?: () => void;
  onOpenSettings?: () => void;
  onUserActionSubmit?: ComponentProps<typeof UserActionPanel>["onSubmit"];
  onRetryResponse: () => Promise<void> | void;
  onRetryStream: () => Promise<void> | void;
  onScroll: (element: HTMLDivElement) => void;
  onStopResponse: () => Promise<void> | void;
  sessionId?: string;
  sessionHistoryError?: unknown;
  showMessageList: boolean;
  showReconnectControls: boolean;
  streamError?: string;
  taloMode?: boolean;
  topClearance?: boolean;
  viewportRef: RefObject<HTMLDivElement | null>;
}

export function ChatSessionTimeline({
  blocks,
  hasOlderHistory = false,
  isLoadingOlderHistory = false,
  olderHistoryError,
  onLoadOlderHistory,
  canRetryResponse,
  contentRef,
  endRef,
  isCancelling,
  isReconnecting,
  renderTurnActions,
  pendingUserAction,
  userActionDisabled,
  userActionError,
  onOpenFiles,
  onOpenSettings,
  onUserActionSubmit,
  onRetryResponse,
  onRetryStream,
  onScroll,
  onStopResponse,
  sessionId,
  sessionHistoryError,
  showMessageList,
  showReconnectControls,
  streamError,
  taloMode = false,
  topClearance = false,
  viewportRef,
}: ChatSessionTimelineProps) {
  const { t } = useTranslation("chat");
  const openWorkspaceWindow = useAppStore((state) => state.openWorkspaceWindow);
  const previousScrollTop = useRef(0);

  return (
    <div
      className="min-h-0 flex-1 overflow-y-auto [overflow-anchor:none]"
      onScroll={(event) => {
        const viewport = event.currentTarget;
        onScroll(viewport);
        if (viewport.scrollTop < 160 && viewport.scrollTop < previousScrollTop.current && hasOlderHistory && !isLoadingOlderHistory && !olderHistoryError) onLoadOlderHistory?.();
        previousScrollTop.current = viewport.scrollTop;
      }}
      data-history-viewport=""
      ref={viewportRef}
    >
      <div className={cn("mx-auto w-full max-w-[920px] space-y-4 px-7 pb-2", topClearance ? "pt-20" : "pt-5")} ref={contentRef}>
        {hasOlderHistory ? <div className="flex flex-col items-center gap-1 py-2">
          <button type="button" disabled={isLoadingOlderHistory} onClick={onLoadOlderHistory}
            className="rounded-lg px-3 py-2 text-xs text-muted hover:bg-hover hover:text-ink focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-60">
            {isLoadingOlderHistory ? t("loadingOlderHistory") : t("loadOlderHistory")}
          </button>
          {olderHistoryError ? <p role="alert" className="text-xs text-danger">{t("olderHistoryFailed")}</p> : null}
        </div> : null}
        {showMessageList ? (
          <MessageList
            actions={<ChatSessionMessageActions onOpenFiles={onOpenFiles} onOpenSettings={onOpenSettings} taloMode={taloMode} />}
            blocks={blocks}
            emptyDetail={t("emptyReadyDetail")}
            emptyTitle={t("emptyReadyTitle")}
            liveUpdatesPaused={isCancelling || isReconnecting || showReconnectControls}
            pendingUserAction={pendingUserAction}
            renderNotice={(notice) =>
              notice.content.type === "swarmCard" ? (
                <SwarmCard
                  notice={notice.content.data}
                  sessionId={sessionId}
                  onOpenSwarm={
                    sessionId
                      ? (swarmId) => openWorkspaceWindow({ kind: "swarm", sessionId, swarmId })
                      : undefined
                  }
                />
              ) : null
            }
            renderTurnActions={renderTurnActions}
            renderUserAction={onUserActionSubmit
              ? (action) => (
                  <UserActionPanel
                    action={action}
                    disabled={userActionDisabled}
                    error={userActionError}
                    onSubmit={onUserActionSubmit}
                  />
                )
              : undefined}
          />
        ) : null}
        {streamError ? <ChatSessionErrorPanel title={streamError} /> : null}
        {sessionHistoryError ? (
          <ChatSessionErrorPanel
            detail={userVisibleErrorMessage(sessionHistoryError, t("unknownSessionHistoryError"))}
            title={t("sessionHistoryFailed")}
          />
        ) : null}
        {showReconnectControls ? (
          <ChatSessionReconnectPanel
            canRetryResponse={canRetryResponse}
            isCancelling={isCancelling}
            onRetryResponse={() => void onRetryResponse()}
            onRetryStream={() => void onRetryStream()}
            onStopResponse={() => void onStopResponse()}
          />
        ) : isReconnecting ? (
          <p className="px-1 py-2 text-sm text-muted" role="status">{t("reconnecting")}</p>
        ) : null}
        <div aria-hidden="true" ref={endRef} />
      </div>
    </div>
  );
}
