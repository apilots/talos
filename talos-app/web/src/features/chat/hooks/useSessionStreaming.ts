import { createClientRequestId } from "@/shared/api/request-id";
import { sessionCheckoutKey } from "@/shared/api/computer-queries";
import { useMutation, useQueryClient } from "@tanstack/react-query";

import { interruptSession } from "../session-interrupt";
import { isActiveTurnRunningError, retryTimelineTurn, startTimelineTurn } from "../api";
import { chatKeys, useConnectionKey } from "./useChatQueries";
import { connectionScope } from "@/shared/store/connection-scope";
import { useSessionQueryInvalidation } from "./useSessionQueryInvalidation";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { useAppStore } from "@/shared/store/app-store";
import { activationModeFromContent } from "../session-input";
import { sessionRouteComputer } from "@/shared/api/session-route";
import {
  bindSubmissionAck, getSessionGeneration,
  observeMessageIdentity, registerLocalSubmission, sessionGenerationScopeKey,
} from "./rowIdentityLedger";
import type { ChatUserInput } from "@/shared/types/ui";
import type { SessionHistoryResponse, StartTurnRequest } from "@talos/sdk-browser";

export function useSessionStreaming(
  sessionId: string,
) {
  const scope = useConnectionKey();
  const routeComputerId = sessionRouteComputer(sessionId);
  const generationScopeKey = sessionGenerationScopeKey(scope, sessionId, routeComputerId);
  const historyKey = chatKeys.sessionHistory(scope, sessionId, routeComputerId);
  const currentActor = () => connectionScope(useAppStore.getState().connection) === scope;
  const streamState = useAppStore((state) => state.streams[sessionId]);
  const setSessionStatus = useAppStore((state) => state.setSessionStatus);
  const resetStream = useAppStore((state) => state.resetStream);
  const setPendingInput = useAppStore((state) => state.setPendingInput);
  const queryClient = useQueryClient();
  const { invalidateSessionQueries } =
    useSessionQueryInvalidation(sessionId);

  const stopMutation = useMutation({
    mutationFn: async ({ turnId, target }: { turnId: string; target: "turn" | "request" }) => {
      if (target === "turn") {
        useAppStore.getState().setStreamMeta(sessionId, {
          isStreaming: true,
          connectionState: "cancelling",
        });
      }
      await interruptSession(queryClient, scope, sessionId, turnId, target === "request");
    },
    onSuccess: async () => {
      await invalidateSessionQueries();
    },
    onError: (error, { target }) => {
      if (target === "request" || !currentActor()) return;
      useAppStore.getState().setStreamError(
        sessionId,
        userVisibleError(error, "Failed to stop response."),
      );
      useAppStore.getState().setSessionStatus(sessionId, "error");
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: false,
        connectionState: "idle",
      });
    },
  });

  const sendMutation = useMutation({
    onMutate: () => {
      stopMutation.reset();
      return { generation: getSessionGeneration(generationScopeKey) };
    },
    mutationFn: async ({
      text,
      request, clientMessageId, clientRequestId,
    }: {
      text: string;
      request?: StartTurnRequest;
      clientMessageId: string;
      clientRequestId: string;
    }) => {
      const submissionGeneration = getSessionGeneration(generationScopeKey);
      const outboundRequest: StartTurnRequest = request
        ? { ...request, clientRequestId }
        : {
            sessionId, input: { content: [{ type: "text", text }] },
            modelSelection: null, userPermissionMode: null, projectId: null, currentDirectory: null, clientRequestId,
          };
      const input = turnUserInput(text, outboundRequest);
      const existingStream = useAppStore.getState().streams[sessionId];
      const { lastEventId, lastEventSeq, pendingPlacementNotices } = existingStream ?? {};
      const registered = registerLocalSubmission(existingStream?.rowIdentities, { clientMessageId, clientRequestId, visible: false });
      resetStream(sessionId);
      if (hasUserInput(input)) {
        setPendingInput(sessionId, { ...input, clientMessageId, clientRequestId, rowKey: registered.entry.rowKey, phase: "local" });
      }
      useAppStore.getState().setStreamError(sessionId, undefined);
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: true, historyGeneration: submissionGeneration, connectionState: "awaiting",
        lastEventId, lastEventSeq, pendingPlacementNotices, activeInput: input,
        activeClientMessageId: clientMessageId, activeClientRequestId: clientRequestId, rowIdentities: registered.ledger,
      });
      setSessionStatus(sessionId, "running");
      await startTimelineTurn(outboundRequest, (messageId) => {
        if (currentActor() && getSessionGeneration(generationScopeKey) === submissionGeneration) {
          markPendingInputAccepted(sessionId, clientMessageId, clientRequestId, messageId, queryClient.getQueryData<SessionHistoryResponse>(historyKey));
        }
      });
    },
    onSuccess: (_data, _variables, context) => {
      if (currentActor() && (context === undefined || getSessionGeneration(generationScopeKey) === context.generation)) {
        void queryClient.invalidateQueries({ queryKey: sessionCheckoutKey(scope, sessionId) });
      }
    },
    onError: async (error, _variables, context) => {
      if (!currentActor()) return;
      if (context !== undefined && getSessionGeneration(generationScopeKey) !== context.generation) return;
      const currentStream = useAppStore.getState().streams[sessionId];
      if (currentStream?.activeClientMessageId !== _variables.clientMessageId) return;
      if (isActiveTurnRunningError(error)) {
        useAppStore.getState().setPendingInput(sessionId, undefined);
        useAppStore.getState().setStreamError(
          sessionId,
          userVisibleError(error, "A turn is already running."),
        );
        useAppStore.getState().setStreamMeta(sessionId, {
          isStreaming: false,
          connectionState: "idle",
          activeMessageId: undefined,
        });
        await invalidateSessionQueries();
        return;
      }
      const isCancelling = currentStream?.connectionState === "cancelling";
      if (isCancelling) {
        return;
      }

      if (currentStream?.isStreaming && currentStream.activeMessageId) {
        useAppStore.getState().setStreamError(sessionId, undefined);
        useAppStore.getState().setStreamMeta(sessionId, {
          isStreaming: true,
          connectionState: "detached",
        });
        setSessionStatus(sessionId, "running");
        await invalidateSessionQueries();
        return;
      }

      useAppStore.getState().setPendingInput(sessionId, undefined);
      useAppStore.getState().setStreamError(
        sessionId,
        userVisibleError(error, "Failed to stream message."),
      );
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: false,
        connectionState: "idle",
      });
      setSessionStatus(sessionId, "error");
      await invalidateSessionQueries();
    },
  });

  const retryMutation = useMutation({
    onMutate: () => {
      stopMutation.reset();
      const stream = useAppStore.getState().streams[sessionId];
      return { activeMessageId: stream?.activeMessageId, generation: getSessionGeneration(generationScopeKey) };
    },
    mutationFn: async ({ clientMessageId, clientRequestId }: { clientMessageId: string; clientRequestId: string }) => {
      const submissionGeneration = getSessionGeneration(generationScopeKey);
      const currentStream = useAppStore.getState().streams[sessionId];
      const input = currentStream?.activeInput;
      const retryOfMessageId = currentStream?.activeMessageId;
      if (!input || !hasUserInput(input) || !retryOfMessageId) {
        throw new Error("No retryable message attempt.");
      }

      const registered = registerLocalSubmission(currentStream?.rowIdentities, { clientMessageId, clientRequestId, visible: false });
      // Retry's existing payload contains text/files, not the prior selection.
      const retryInput = { ...input };
      delete retryInput.activationMode;
      resetStream(sessionId);
      setPendingInput(sessionId, { ...retryInput, clientMessageId, clientRequestId, rowKey: registered.entry.rowKey, phase: "local" });
      useAppStore.getState().setStreamError(sessionId, undefined);
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: true, historyGeneration: submissionGeneration, connectionState: "awaiting",
        lastEventId: currentStream?.lastEventId, lastEventSeq: currentStream?.lastEventSeq,
        activeInput: retryInput, activeClientMessageId: clientMessageId,
        activeClientRequestId: clientRequestId, rowIdentities: registered.ledger, retryOfMessageId,
      });
      setSessionStatus(sessionId, "running");
      await retryTimelineTurn({
        sessionId,
        clientMessageId,
        retryOfMessageId,
        input: {
          content: [
            ...(input.text.trim() ? [{ type: "text" as const, text: input.text }] : []),
            ...input.fileIds.map((fileId) => ({ type: "file" as const, fileId })),
          ],
        },
      }, (messageId) => {
        if (currentActor() && getSessionGeneration(generationScopeKey) === submissionGeneration) {
          markPendingInputAccepted(sessionId, clientMessageId, clientRequestId, messageId, queryClient.getQueryData<SessionHistoryResponse>(historyKey));
        }
      });
    },
    onError: (error, variables, source) => {
      if (!currentActor()) return;
      if (source !== undefined && getSessionGeneration(generationScopeKey) !== source.generation) return;
      const state = useAppStore.getState();
      const stream = state.streams[sessionId];
      if (stream?.activeClientMessageId !== variables.clientMessageId) return;
      if (source?.activeMessageId && stream?.pendingInput?.phase === "local" && !stream.activeMessageId) {
        state.setStreamMeta(sessionId, { activeMessageId: source.activeMessageId });
      }
      useAppStore.getState().setPendingInput(sessionId, undefined);
      useAppStore.getState().setStreamError(
        sessionId,
        userVisibleError(error, "Failed to retry response."),
      );
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: false,
        connectionState: "idle",
      });
      setSessionStatus(sessionId, "error");
    },
  });

  const submit = ({ text, request }: { text: string; request?: StartTurnRequest }) =>
    sendMutation.mutateAsync({ text, request, clientMessageId: createClientMessageId(), clientRequestId: request?.clientRequestId ?? createClientRequestId() });
  return {
    sendMutation: { mutateAsync: submit },
    requestStopError: stopMutation.isError && stopMutation.variables.target === "request"
      ? { requestId: stopMutation.variables.turnId, error: stopMutation.error } : undefined,
    streamState,
    stopResponse: (turnId: string, target: "turn" | "request" = "turn") => {
      if (stopMutation.isPending) {
        return Promise.resolve();
      }
      return stopMutation.mutateAsync({ turnId, target });
    },
    retryResponse: () => {
      if (retryMutation.isPending) return Promise.resolve();
      const stream = useAppStore.getState().streams[sessionId];
      const resendingRetry = stream?.retryOfMessageId === stream?.activeMessageId && Boolean(stream?.retryOfMessageId);
      return retryMutation.mutateAsync({
        clientMessageId: resendingRetry && stream?.activeClientMessageId ? stream.activeClientMessageId : createClientMessageId(),
        clientRequestId: resendingRetry && stream?.activeClientRequestId ? stream.activeClientRequestId : createClientRequestId(),
      });
    },
    canRetryResponse: Boolean(
      !retryMutation.isPending && streamState?.activeInput &&
        hasUserInput(streamState.activeInput) &&
        streamState.activeMessageId,
    ),
    sendText: (text: string, request?: StartTurnRequest) => {
      const content = text.trim();
      const hasFiles = request?.input.content.some((item) => item.type === "file");
      if (!content && !hasFiles) {
        return Promise.resolve();
      }
      return submit({ text: content, request });
    },
    isStreaming: streamState?.isStreaming ?? false,
    isCancelling:
      stopMutation.isPending ||
      streamState?.connectionState === "cancelling",
  };
}

function turnUserInput(text: string, request?: StartTurnRequest): ChatUserInput {
  const fileIds =
    request?.input.content.flatMap((item) => (item.type === "file" ? [item.fileId] : [])) ?? [];
  const activationMode = activationModeFromContent(request?.input.content ?? []);
  return { text, fileIds, ...(activationMode ? { activationMode } : {}) };
}

function hasUserInput(input: ChatUserInput) {
  return Boolean(input.text.trim() || input.fileIds.length > 0);
}

function createClientMessageId() {
  return typeof globalThis.crypto?.randomUUID === "function"
    ? `client_${globalThis.crypto.randomUUID()}`
    : `client_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}

function markPendingInputAccepted(
  sessionId: string, clientMessageId: string, clientRequestId: string, serverMessageId: string, history?: SessionHistoryResponse,
) {
  const store = useAppStore.getState();
  const stream = store.streams[sessionId];
  const currentPendingInput = stream?.pendingInput;
  if (!currentPendingInput || currentPendingInput.clientMessageId !== clientMessageId ||
    stream.activeClientRequestId !== clientRequestId) return;
  const historyTurn = history?.data.find((turn) =>
    turn.result.result.messages.some((message) => message.messageId === serverMessageId),
  );
  const rowIdentities = historyTurn
    ? observeMessageIdentity(stream?.rowIdentities, { messageId: serverMessageId, turnId: historyTurn.identity.turnId, visible: true }).ledger
    : stream?.rowIdentities;
  const bound = bindSubmissionAck(rowIdentities, {
    clientMessageId, clientRequestId, messageId: serverMessageId, turnId: historyTurn?.identity.turnId ?? stream?.activeTurnId, visible: true,
  });
  const alreadyVisibleInStream = Boolean(stream?.blocks.some((block) => block.kind === "user" && block.messageId === serverMessageId));
  store.setPendingInput(sessionId, historyTurn ? undefined : {
    ...currentPendingInput, clientRequestId, serverMessageId,
    rowKey: bound.entry?.rowKey ?? currentPendingInput.rowKey ?? clientMessageId,
    phase: alreadyVisibleInStream ? "completed" : "accepted",
  });
  store.setStreamMeta(sessionId, { activeMessageId: serverMessageId, rowIdentities: bound.ledger });
}
