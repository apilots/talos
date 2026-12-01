import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import type { ComponentProps, RefObject } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { MessageList } from "@/widgets/message-list/MessageList";
import { SessionActivityTimeline } from "@/widgets/message-list/SessionActivityTimeline";
import { UserActionPanel, useSessionActivityActions, useSessionActivityQuery } from "@/features/chat";
import { ChatSessionReconnectPanel } from "./ChatSessionReconnectPanel";
import { ChatSessionErrorPanel, ChatSessionMessageActions } from "./ChatSessionStatusPanels";

interface ChatSessionTimelineProps {
  sessionId: string;
  blocks: ComponentProps<typeof MessageList>["blocks"];
  canRetryResponse: boolean;
  contentRef: RefObject<HTMLDivElement | null>;
  endRef: RefObject<HTMLDivElement | null>;
  isCancelling: boolean;
  isReconnecting: boolean;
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
  sessionHistoryError?: unknown;
  showMessageList: boolean;
  showReconnectControls: boolean;
  streamError?: string;
  taloMode?: boolean;
  topClearance?: boolean;
  viewportRef: RefObject<HTMLDivElement | null>;
}

export function ChatSessionTimeline({
  sessionId,
  blocks,
  canRetryResponse,
  contentRef,
  endRef,
  isCancelling,
  isReconnecting,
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
  sessionHistoryError,
  showMessageList,
  showReconnectControls,
  streamError,
  taloMode = false,
  topClearance = false,
  viewportRef,
}: ChatSessionTimelineProps) {
  const { t } = useTranslation("chat");
  const activity = useSessionActivityQuery(sessionId);
  const activityActions = useSessionActivityActions(sessionId);

  return (
    <div
      className="min-h-0 flex-1 overflow-y-auto"
      onScroll={(event) => onScroll(event.currentTarget)}
      ref={viewportRef}
    >
      <div className={cn("mx-auto w-full max-w-[920px] space-y-4 px-7 pb-2", topClearance ? "pt-20" : "pt-5")} ref={contentRef}>
        {showMessageList ? (
          <MessageList
            actions={<ChatSessionMessageActions onOpenFiles={onOpenFiles} onOpenSettings={onOpenSettings} taloMode={taloMode} />}
            blocks={blocks}
            emptyDetail={t("emptyReadyDetail")}
            emptyTitle={t("emptyReadyTitle")}
            liveUpdatesPaused={isCancelling || isReconnecting || showReconnectControls}
            pendingUserAction={pendingUserAction}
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
        <SessionActivityTimeline key={sessionId} error={activity.error} event={activity.data}
          onCancel={activityActions.cancel} onRespond={activityActions.respond}
          onRetry={() => { void activity.refetch(); }}
          renderAction={(action, controls) => <UserActionPanel action={action} {...controls} />} />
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
