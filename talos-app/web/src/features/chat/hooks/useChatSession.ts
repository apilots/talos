import { useEffect, useMemo } from "react";
import { createClientRequestId } from "@/shared/api/request-id";
import { sessionReadErrorMessage } from "../session-read";
import { useTranslation } from "react-i18next";
import { apiErrorMessage, userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";

import { useSessionBlocks } from "./useSessionBlocks";
import { useSessionStreaming } from "./useSessionStreaming";
import { useSessionMessageQueue } from "./useSessionMessageQueue";
import { useActiveTurnQuery, useSessionHistoryQuery } from "./useChatQueries";
import {
  useChatSessionTimelineLifecycle,
} from "./useChatSessionTimelineLifecycle";
import { createInitialTurnRequest, submitTurnInput } from "../api";
import {
  clearInactiveTurnSnapshot,
} from "../stream-events";
import { activeContextCompaction } from "../timeline-state";
import { buildQueuedInput, type SendTextOptions } from "../session-input";
export type { SendTextOptions } from "../session-input";
import { useProductScope } from "@/features/computers";
import { useAppStore } from "@/shared/store/app-store";
import { buildSessionInputHistory, sessionInputHistoryHasMessage } from "../session-input-history";
import { automationTurnTiming } from "../automation-runtime";

const ACTIVE_TURN_NOT_FOUND_CODES = [
  AppProtocol.ErrorCode.ResourceNotFound,
  AppProtocol.ErrorCode.SessionNotFound,
] as const satisfies readonly AppProtocol.ErrorCode[];

export function useSessionDraft(sessionId: string) {
  const scope = useProductScope();
  const draftKey = JSON.stringify([scope, sessionId]);
  const draft = useAppStore((state) => state.composerDrafts[draftKey] ?? "");
  const saveDraft = useAppStore((state) => state.saveComposerDraft);
  const setDraft = (text: string) => saveDraft(draftKey, text);
  return { draftKey, draft, setDraft };
}

export function useChatSession(
  sessionId: string,
  serverMessageCount?: number,
  sendPolicy: AppProtocol.SessionMessageSendPolicy = "queue",
  dynamicInput = true,
  delegatedRequestId?: string,
) {
  const { t } = useTranslation("errors");
  const { draftKey, draft, setDraft } = useSessionDraft(sessionId);
  const clearSubmittedDraft = () => {
    if (useAppStore.getState().composerDrafts[draftKey] === draft) setDraft("");
  };
  const sessionAvailable = serverMessageCount !== undefined;
  const streamState = useAppStore((state) => state.streams[sessionId]);
  const sessionHistoryQuery = useSessionHistoryQuery(sessionId, sessionAvailable);
  const activeTurnQuery = useActiveTurnQuery(
    sessionId,
    sessionAvailable && !streamState?.isStreaming,
  );
  const activeTurn = activeTurnQuery.data?.activeTurn;
  const activeTurnReadError = sessionAvailable && !streamState?.isStreaming ? activeTurnQuery.error : null;
  const pollQueue = sessionAvailable && !streamState?.isStreaming;
  const messageQueue = useSessionMessageQueue(sessionId, pollQueue);
  const {
    contextCompaction,
    retryTimeline,
    restartTimeline,
    remoteActiveTurnId,
    setCompactionObservationActive,
  } = useChatSessionTimelineLifecycle({
    activeTurnQuery,
    messageQueue,
    sessionHistoryQuery,
    sessionId,
    sessionAvailable,
    streamState,
  });
  const compacting = Boolean(activeContextCompaction(streamState));
  const pendingInput = streamState?.pendingInput;
  const pendingInputServerMessageId = streamState?.pendingInput?.serverMessageId;
  const {
    isCancelling,
    isStreaming,
    retryResponse,
    sendMutation,
    sendText: streamText,
    stopResponse,
    requestStopError,
    canRetryResponse,
  } =
    useSessionStreaming(sessionId);
  const { blocks, pendingRequestId } = useSessionBlocks({
    delegatedRequestId,
    isCancelling,
    sessionId,
    streamState,
    sessionHistory: sessionHistoryQuery.data,
  });
  const isResponding = isStreaming || Boolean(pendingRequestId);
  const inputHistory = useMemo(
    () => buildSessionInputHistory(sessionHistoryQuery.data, pendingInput),
    [pendingInput, sessionHistoryQuery.data],
  );
  const activeTurnId = streamState?.isStreaming
    ? streamState.activeTurnId
    : remoteActiveTurnId;

  useEffect(() => {
    const error = activeTurnQuery.error;
    const current = useAppStore.getState().streams[sessionId];
    if (activeTurn === null && !current?.isStreaming &&
      (!current?.activeTurnId || activeTurnQuery.data?.latestEventId === current.lastEventId)) {
      clearInactiveTurnSnapshot(sessionId, "idle_snapshot");
      return;
    }
    if (
      !(error instanceof TalosApiError) ||
      !ACTIVE_TURN_NOT_FOUND_CODES.some((code) => code === error.code)
    ) {
      return;
    }
    clearInactiveTurnSnapshot(sessionId, "resource_not_found");
  }, [activeTurn, activeTurnQuery.data?.latestEventId, activeTurnQuery.error, sessionId]);

  useEffect(() => {
    const activeMessageId = streamState?.activeMessageId;
    if (!activeMessageId) {
      return;
    }

    const historyHasActiveMessage = Boolean(
      sessionHistoryQuery.data?.data.some((turn) =>
        turn.result.result.messages.some((message) => message.messageId === activeMessageId),
      ),
    );
    if (!historyHasActiveMessage) {
      return;
    }

    const historyHasPendingInput =
      Boolean(pendingInputServerMessageId) &&
      sessionInputHistoryHasMessage(inputHistory, pendingInputServerMessageId);
    const state = useAppStore.getState();
    state.resetLiveResponse(sessionId);
    if (historyHasPendingInput) {
      state.setPendingInput(sessionId, undefined);
    }
    state.setStreamMeta(sessionId, {
      activeMessageId: undefined,
      activeInput: undefined,
      activeClientMessageId: undefined,
      lastSequence: undefined,
    });
  }, [
    sessionId,
    streamState?.activeMessageId,
    streamState?.isStreaming,
    streamState?.pendingUserAction,
    pendingInput,
    pendingInputServerMessageId,
    inputHistory,
    sessionHistoryQuery.data,
  ]);

  const sendText = (text: string, options?: SendTextOptions) => {
    const content = text.trim();
    const fileIds = options?.fileIds ?? [];
    if (!content && fileIds.length === 0) {
      return Promise.resolve();
    }
    const stream = useAppStore.getState().streams[sessionId];
    const retryAdmission = stream?.error?.code === AppProtocol.ErrorCode.SessionHeld;
    if (!retryAdmission && activeContextCompaction(stream)) {
      return Promise.reject(new TalosApiError({ code: AppProtocol.ErrorCode.Conflict, message: "Context is compacting. Wait for it to finish before sending.", localization: null }));
    }
    if (!retryAdmission && (activeTurnId || isStreaming)) {
      return messageQueue.add(buildQueuedInput(content, options)).then(() => undefined);
    }
    const request = options ? createInitialTurnRequest(sessionId, content, { ...options, gitPlacement: undefined }) : undefined;
    return streamText(content, request);
  };

  return {
    blocks,
    inputHistory,
    draft,
    draftKey,
    clearSubmittedDraft,
    setDraft,
    sendText,
    sendTurn: async (options?: SendTextOptions, promptOverride?: string) => {
      const text = (promptOverride ?? draft).trim();
      const fileIds = options?.fileIds ?? [];
      if (!text && fileIds.length === 0) {
        return;
      }
      const stream = useAppStore.getState().streams[sessionId];
      const retryAdmission = stream?.error?.code === AppProtocol.ErrorCode.SessionHeld;
      if (!retryAdmission && activeContextCompaction(stream)) {
        throw new TalosApiError({ code: AppProtocol.ErrorCode.Conflict, message: "Context is compacting. Wait for it to finish before sending.", localization: null });
      }
      const running = !retryAdmission && Boolean(activeTurnId || isStreaming);
      if (running && options?.gitPlacement) {
        throw new TalosApiError({ code: AppProtocol.ErrorCode.ActiveTurnRunning, message: "Wait for the current Turn before changing the Git checkout.", localization: null });
      }
      const input = buildQueuedInput(text, options);
      const body = JSON.stringify(input);
      const saved = useAppStore.getState().composerRequests[draftKey];
      // A lost receipt can outlive the original Turn. Reconcile it before routing a fresh send.
      const retry = saved?.sessionId === sessionId && saved.turnId && saved.body === body && !options?.gitPlacement
        ? saved : undefined;
      const canSteer = running && !isCancelling && !streamState?.pendingUserAction &&
        (streamState?.isStreaming || activeTurn?.state === "running") &&
        dynamicInput && !options?.skillSelection && sendPolicy === "steer";
      const turnId = retry?.turnId ?? (canSteer ? activeTurnId : undefined);
      if (turnId) {
        const requestId = retry?.requestId ?? createClientRequestId();
        const release = () => {
          const state = useAppStore.getState();
          if (state.composerRequests[draftKey]?.requestId === requestId) state.saveComposerRequest(draftKey);
        };
        useAppStore.getState().saveComposerRequest(draftKey, { sessionId, turnId, body, requestId });
        try {
          await submitTurnInput({
            identity: { sessionId, turnId },
            input: { type: "message", input },
            clientRequestId: requestId,
          });
          release();
          clearSubmittedDraft();
          return;
        } catch (error) {
          // Keep the original identity for ambiguous failures. A retry never targets a different Turn.
          if (!(error instanceof TalosApiError)) throw error;
          const code = AppProtocol.ErrorCode;
          if (error.code === code.Timeout || error.code === code.ServiceUnavailable || error.code === code.InternalError) throw error;
          release();
          if (error.code !== code.ResourceNotFound) throw error;
          const active = await activeTurnQuery.refetch();
          if (!active.isSuccess || active.data.activeTurn !== null) throw error;
          const history = await sessionHistoryQuery.refetch();
          const last = history.data?.data.at(-1);
          if (!history.isSuccess || last?.identity.turnId !== turnId ||
              last.identity.sessionId !== sessionId || last.result.status !== "completed" ||
              last.completedEventSeq !== active.data.lastCompletedEventSeq) throw error;
        }
      } else if (running) {
        await messageQueue.add(input);
        clearSubmittedDraft();
        return;
      }
      const request = options ? createInitialTurnRequest(sessionId, text, options) : undefined;
      return sendMutation.mutateAsync({ text, request }).then(() => {
        // A rejected admission keeps the original draft and one-shot Skill mode.
        clearSubmittedDraft();
      });
    },
    retryStream: retryTimeline,
    restartTimeline,
    retryResponse,
    canRetryResponse,
    stopResponse: () => {
      // During admission the new turn has no ID yet. Never stop an older request in its place.
      const stopping = activeTurnId ? stopResponse(activeTurnId)
        : !isStreaming && pendingRequestId ? stopResponse(pendingRequestId, "request") : undefined;
      // The timeline displays both stream errors and request-specific stop errors.
      return stopping?.catch(() => undefined) ?? Promise.resolve();
    },
    isStreaming: isResponding,
    isCancelling,
    contextCompaction,
    setCompactionObservationActive,
    activeTurnId,
    automationTurn: automationTurnTiming(sessionId, activeTurnId, streamState, activeTurn),
    messageQueue: {
      ...messageQueue,
      activeTurnId,
      canStart: !compacting && !isResponding && !activeTurnId && !streamState?.pendingUserAction,
      canSteer: dynamicInput && !compacting && !streamState?.pendingUserAction && activeTurn?.state !== "waitingForInput",
      start: async (messageId?: string) => {
        const response = await messageQueue.start(messageId);
        await activeTurnQuery.refetch();
        return response;
      },
    },
    pendingUserAction: streamState?.pendingUserAction,
    streamConnectionState: streamState?.connectionState ?? "idle",
    showReconnectControls: Boolean(activeTurnReadError) || (streamState?.showReconnectControls ?? false),
    streamError: activeTurnReadError
      ? sessionReadErrorMessage(activeTurnReadError, t("activeTurnFailed"))
      : streamState?.error ? apiErrorMessage(streamState.error)
      : requestStopError && (requestStopError.requestId === pendingRequestId ||
        (requestStopError.error instanceof TalosApiError && requestStopError.error.code === AppProtocol.ErrorCode.RunCleanupUnconfirmed))
        ? userVisibleErrorMessage(requestStopError.error, t("agents:stopFailed")) : undefined,
    sessionHistoryQuery,
  };
}
