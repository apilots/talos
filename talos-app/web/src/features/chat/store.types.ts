import type {
  ChatRenderBlock,
  ChatTimelinePhase,
  ChatTimelineItem,
  ChatTurnMetrics,
  ChatUserInput,
  PendingInput,
  SessionUiStatus,
  StreamSessionState,
} from "@/shared/types/ui";

export interface ChatSlice {
  sessionAliases: Record<string, string>;
  transientStatuses: Record<string, SessionUiStatus>;
  streams: Record<string, StreamSessionState>;
  deleteSessionAlias: (sessionId: string) => void;
  setSessionStatus: (sessionId: string, status: SessionUiStatus | undefined) => void;
  resetStream: (sessionId: string, options?: { clearIdentities?: boolean; historyGeneration?: number }) => void;
  resetLiveResponse: (sessionId: string, options?: { clearNotices?: boolean }) => void;
  restoreTurnContent: (sessionId: string, blocks: ChatRenderBlock[], metrics: ChatTurnMetrics) => void;
  upsertNotice: (sessionId: string, eventId: string, notice: import("@talos/sdk-core").AppProtocol.AgentSystemNotice) => void;
  upsertUserInputBlock: (
    sessionId: string,
    turnId: string,
    messageId: string,
    input: ChatUserInput,
  ) => void;
  setPendingInput: (sessionId: string, input?: PendingInput) => void;
  upsertTimelineItem: (sessionId: string, turnId: string, item: ChatTimelineItem) => void;
  replaceTimelineItem: (sessionId: string, turnId: string, item: ChatTimelineItem) => void;
  appendTimelineItemText: (
    sessionId: string,
    turnId: string,
    item: ChatTimelineItem,
    chunk: string,
    sequence?: number,
  ) => void;
  commitTimelineAssistantText: (
    sessionId: string,
    turnId: string,
    itemId: string,
    phase: ChatTimelinePhase,
  ) => void;
  updateTimelineTool: (
    sessionId: string,
    turnId: string,
    itemId: string,
    payload: Partial<Extract<ChatTimelineItem, { kind: "tool_call" }>>,
  ) => void;
  setTimelineLive: (sessionId: string, live: boolean, completedTurnId?: string) => void;
  setTurnMetrics: (sessionId: string, turnId: string, metrics: ChatTurnMetrics) => void;
  setPendingUserAction: (
    sessionId: string,
    pendingUserAction?: StreamSessionState["pendingUserAction"],
  ) => void;
  setStreamError: (sessionId: string, error?: import("@talos/sdk-browser").AppProtocol.ApiError) => void;
  setStreamMeta: (
    sessionId: string,
    meta: Partial<
      Pick<
        StreamSessionState,
        | "lastOutcome"
        | "isStreaming"
        | "error"
        | "historyGeneration"
        | "serverHistoryGeneration"
        | "automationInput"
        | "pendingAutomationInputs" | "pendingSteering" | "steeringEnded" | "pendingPlacementNotices"
        | "activeTurnId"
        | "activeMessageId"
        | "lastEventId"
        | "lastEventSeq"
        | "lastSequence"
        | "connectionState"
        | "observationConnected"
        | "reconnectAttempt"
        | "showReconnectControls"
        | "activeInput"
        | "activeClientMessageId"
        | "activeClientRequestId"
        | "retryOfMessageId"
        | "rowIdentities"
      >
    >,
  ) => void;
}

export type ChatSliceSetter = (updater: (state: ChatSlice) => Partial<ChatSlice>) => void;
