import { sessionReadErrorMessage } from "@/features/chat";
import { useRef, type ComponentProps, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { MessageList } from "@/widgets/message-list/MessageList";
import { conversationColumn } from "./conversation-layout";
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
  onOpenFiles?: () => void;
  onOpenSettings?: () => void;
  onRetryResponse: () => Promise<void> | void;
  onRetryStream: () => Promise<void> | void;
  onScroll: (element: HTMLDivElement) => void;
  onStopResponse: () => Promise<void> | void;
  sessionHistoryError?: unknown;
  onRetryHistory: () => void;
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
  onOpenFiles,
  onOpenSettings,
  onRetryResponse,
  onRetryStream,
  onScroll,
  onStopResponse,
  sessionHistoryError,
  onRetryHistory,
  showMessageList,
  showReconnectControls,
  streamError,
  taloMode = false,
  topClearance = false,
  viewportRef,
}: ChatSessionTimelineProps) {
  const { t } = useTranslation("chat");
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
      <div className={cn(conversationColumn, "space-y-4 pb-2", topClearance ? "pt-20" : "pt-5")} ref={contentRef}>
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
            renderTurnActions={renderTurnActions}
          />
        ) : null}
        {streamError ? <ChatSessionErrorPanel title={streamError} /> : null}
        {sessionHistoryError ? (
          <ChatSessionErrorPanel
            onRetry={onRetryHistory}
            retrying={isLoadingOlderHistory}
            detail={sessionReadErrorMessage(sessionHistoryError, t("unknownSessionHistoryError"))}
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
