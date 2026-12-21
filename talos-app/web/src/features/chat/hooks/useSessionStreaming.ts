import { sessionCheckoutKey } from "@/shared/api/product-queries";
import { useMutation, useQueryClient } from "@tanstack/react-query";

import { cancelActiveTurn, isActiveTurnRunningError, retryTimelineTurn, startTimelineTurn } from "../api";
import { useConnectionKey } from "./useChatQueries";
import { connectionScope } from "@/shared/store/connection-scope";
import { useSessionQueryInvalidation } from "./useSessionQueryInvalidation";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { useAppStore } from "@/shared/store/app-store";
import { activationModeFromContent } from "../session-input";
import type { ChatUserInput } from "@/shared/types/ui";
import type { StartTurnRequest } from "@talos/sdk-browser";

export function useSessionStreaming(
  sessionId: string,
) {
  const scope = useConnectionKey();
  const currentActor = () => connectionScope(useAppStore.getState().connection) === scope;
  const streamState = useAppStore((state) => state.streams[sessionId]);
  const setSessionStatus = useAppStore((state) => state.setSessionStatus);
  const resetStream = useAppStore((state) => state.resetStream);
  const setPendingInput = useAppStore((state) => state.setPendingInput);
  const queryClient = useQueryClient();
  const { invalidateSessionQueries } =
    useSessionQueryInvalidation(sessionId);

  const stopMutation = useMutation({
    mutationFn: async (turnId: string) => {
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: true,
        connectionState: "cancelling",
      });
      await cancelActiveTurn(sessionId, turnId);
    },
    onSuccess: async () => {
      await invalidateSessionQueries();
    },
    onError: (error) => {
      if (!currentActor()) return;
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
    mutationFn: async ({
      text,
      request,
    }: {
      text: string;
      request?: StartTurnRequest;
    }) => {
      const clientMessageId = createClientMessageId();
      const input = turnUserInput(text, request);
      const { lastEventId, lastEventSeq, pendingPlacementNotices } = useAppStore.getState().streams[sessionId] ?? {};
      resetStream(sessionId);
      if (hasUserInput(input)) {
        setPendingInput(sessionId, { ...input, clientMessageId, phase: "local" });
      }
      useAppStore.getState().setStreamError(sessionId, undefined);
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: true,
        connectionState: "awaiting",
        lastEventId,
        lastEventSeq,
        pendingPlacementNotices,
        activeInput: input,
        activeClientMessageId: clientMessageId,
      });
      setSessionStatus(sessionId, "running");
      await startTimelineTurn(request ?? {
        sessionId,
        input: { content: [{ type: "text", text }] },
        modelSelection: null,
        userPermissionMode: null,
        projectId: null,
        currentDirectory: null,
        clientRequestId: null,
      }, (messageId) => {
        if (currentActor()) markPendingInputAccepted(sessionId, clientMessageId, messageId);
      });
    },
    onSuccess: () => {
      if (currentActor()) void queryClient.invalidateQueries({ queryKey: sessionCheckoutKey(scope, sessionId) });
    },
    onError: async (error) => {
      if (!currentActor()) return;
      const currentStream = useAppStore.getState().streams[sessionId];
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
      const stream = useAppStore.getState().streams[sessionId];
      return { activeMessageId: stream?.activeMessageId, retryWakeToken: stream?.retryWakeToken };
    },
    mutationFn: async () => {
      const currentStream = useAppStore.getState().streams[sessionId];
      const input = currentStream?.activeInput;
      const retryOfMessageId = currentStream?.activeMessageId;
      const clientMessageId = currentStream?.activeClientMessageId ?? createClientMessageId();
      if (!input || !hasUserInput(input) || !retryOfMessageId) {
        throw new Error("No retryable message attempt.");
      }

      // Retry's existing payload contains text/files, not the prior selection.
      const retryInput = { ...input };
      delete retryInput.activationMode;
      resetStream(sessionId);
      setPendingInput(sessionId, { ...retryInput, clientMessageId, phase: "local" });
      useAppStore.getState().setStreamError(sessionId, undefined);
      useAppStore.getState().setStreamMeta(sessionId, {
        isStreaming: true,
        connectionState: "awaiting",
        lastEventId: currentStream?.lastEventId,
        lastEventSeq: currentStream?.lastEventSeq,
        activeInput: retryInput,
        activeClientMessageId: clientMessageId,
      });
      setSessionStatus(sessionId, "running");
      await retryTimelineTurn({
        sessionId,
        clientMessageId,
        retryOfMessageId,
        ...(currentStream.retryWakeToken !== undefined && { retryWakeToken: currentStream.retryWakeToken }),
        input: {
          content: [
            ...(input.text.trim() ? [{ type: "text" as const, text: input.text }] : []),
            ...input.fileIds.map((fileId) => ({ type: "file" as const, fileId })),
          ],
        },
      }, (messageId) => {
        if (currentActor()) markPendingInputAccepted(sessionId, clientMessageId, messageId);
      });
    },
    onError: (error, _, source) => {
      if (!currentActor()) return;
      const state = useAppStore.getState();
      const stream = state.streams[sessionId];
      if (source?.activeMessageId && stream?.pendingInput?.phase === "local" && !stream.activeMessageId) {
        state.setStreamMeta(sessionId, { activeMessageId: source.activeMessageId });
        state.setStreamMeta(sessionId, { retryWakeToken: source.retryWakeToken });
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
      // Refreshing Session details after a rejected Retry would wake its sleeping Worker.
      setSessionStatus(sessionId, "error");
    },
  });

  return {
    sendMutation,
    stopMutation,
    streamState,
    stopResponse: (turnId: string) => {
      if (stopMutation.isPending) {
        return Promise.resolve();
      }
      return stopMutation.mutateAsync(turnId);
    },
    retryResponse: () => retryMutation.isPending ? Promise.resolve() : retryMutation.mutateAsync(),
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
      return sendMutation.mutateAsync({ text: content, request });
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
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return `client_${globalThis.crypto.randomUUID()}`;
  }
  return `client_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}

function markPendingInputAccepted(
  sessionId: string,
  clientMessageId: string,
  serverMessageId: string,
) {
  const currentPendingInput = useAppStore.getState().streams[sessionId]?.pendingInput;
  if (!currentPendingInput || currentPendingInput.clientMessageId !== clientMessageId) {
    return;
  }
  useAppStore.getState().setPendingInput(sessionId, {
    ...currentPendingInput,
    serverMessageId,
    phase: "accepted",
  });
  useAppStore.getState().setStreamMeta(sessionId, {
    activeMessageId: serverMessageId,
  });
}
