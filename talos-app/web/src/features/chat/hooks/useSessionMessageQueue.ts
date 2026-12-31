import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type {
  AgentUserInput,
  MessageQueue,
  MessageQueueChangedNotification,
  MessageQueueAddRequest,
  MessageQueueUpdateRequest,
} from "@talos/sdk-browser";

import { MessageQueueSync } from "../message-queue-sync";
import { getTalosClient } from "@/shared/api/client";
import { createClientRequestId } from "@/shared/api/request-id";
import { useAppStore } from "@/shared/store/app-store";
import { activeContextCompaction } from "../timeline-state";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";

export function useSessionMessageQueue(sessionId: string, pollWhileIdle = false, nodeId?: string) {
  useTranslation("errors");
  const [queue, setQueue] = useState<MessageQueue>();
  const [error, setError] = useState<ReturnType<typeof userVisibleError>>();
  const syncRef = useRef<MessageQueueSync | undefined>(undefined);

  useEffect(() => {
    setQueue(undefined);
    setError(undefined);
  }, [sessionId]);

  // Active Turns use revision notifications; idle Sessions refresh the same owner.
  const onDisconnect = useCallback(() => {
    syncRef.current?.clear();
    syncRef.current = undefined;
  }, []);
  useEffect(() => onDisconnect, [onDisconnect, sessionId]);

  const onOpen = useCallback((onError: (error: unknown) => void) => {
    const reportError = (error: unknown) => {
      if (syncRef.current !== sync) return;
      setError(userVisibleError(error, "Message queue reconciliation failed."));
      onError(error);
    };
    const sync = new MessageQueueSync({
      list: async () => (await getTalosClient({ sessionId, nodeId, readOnly: true })).messageQueue.list({ sessionId }),
      onChange: (nextQueue) => {
        setQueue(nextQueue);
        if (nextQueue) setError(undefined);
      },
      onError: reportError,
    });
    syncRef.current?.clear();
    syncRef.current = sync;
    void sync.refresh().catch(reportError);
  }, [sessionId, nodeId]);

  useEffect(() => {
    if (!pollWhileIdle) return;
    const reportError = (failure: unknown) => {
      setError(userVisibleError(failure, "Message queue reconciliation failed."));
    };
    onOpen(reportError);
    const timer = window.setInterval(() => {
      void syncRef.current?.refresh().catch(reportError);
    }, 4_000);
    return () => window.clearInterval(timer);
  }, [onOpen, pollWhileIdle]);

  const onMessageQueueChanged = useCallback((change: MessageQueueChangedNotification) => {
    if (change.sessionId === sessionId) {
      syncRef.current?.observe(change.revision);
    }
  }, [sessionId]);

  const applyMutation = useCallback(async (operation: () => Promise<MessageQueue>) => {
    try {
      const result = await operation();
      const sync = syncRef.current;
      if (sync) {
        sync.apply(result);
      } else {
        setQueue((current) =>
          !current || result.revision >= current.revision ? result : current,
        );
      }
      setError(undefined);
      return result;
    } catch (operationError) {
      setError(userVisibleError(operationError, "Message queue operation failed."));
      throw operationError;
    }
  }, []);

  const runQueueAction = useCallback(
    async <T,>(operation: () => Promise<T>, fallbackMessage: string) => {
      try {
        const response = await operation();
        await syncRef.current?.refresh();
        setError(undefined);
        return response;
      } catch (operationError) {
        setError(userVisibleError(operationError, fallbackMessage));
        throw operationError;
      }
    },
    [],
  );

  return {
    onOpen,
    onMessageQueueChanged,
    onDisconnect,
    queue,
    error: error ? apiErrorMessage(error) : undefined,
    add: (input: AgentUserInput) =>
      applyMutation(async () => (await getTalosClient({ sessionId, nodeId })).messageQueue.add({ sessionId, input } satisfies MessageQueueAddRequest)),
    update: (messageId: string, input: AgentUserInput) =>
      applyMutation(async () => (await getTalosClient({ sessionId, nodeId })).messageQueue.update({
        sessionId,
        messageId,
        input,
      } satisfies MessageQueueUpdateRequest)),
    delete: (messageId: string) =>
      applyMutation(async () => (await getTalosClient({ sessionId, nodeId })).messageQueue.delete({ sessionId, messageId })),
    reorder: (messageIds: string[]) =>
      applyMutation(async () => (await getTalosClient({ sessionId, nodeId })).messageQueue.reorder({ sessionId, messageIds })),
    steer: (messageId: string, turnId: string) =>
      runQueueAction(
        async () => {
          const client = await clientForDispatch(sessionId, nodeId);
          return client.turns.input({
            identity: { sessionId, turnId },
            input: { type: "queuedMessage", messageId },
            clientRequestId: createClientRequestId(),
          });
        },
        "Failed to steer queued message.",
      ),
    start: (messageId?: string) =>
      runQueueAction(
        async () => (await clientForDispatch(sessionId, nodeId)).messageQueue.start({
          sessionId,
          messageId: messageId ?? null,
        }),
        "Failed to start queued message.",
      ),
  };
}

async function clientForDispatch(sessionId: string, nodeId?: string) {
  const client = await getTalosClient({ sessionId, nodeId });
  if (activeContextCompaction(useAppStore.getState().streams[sessionId])) {
    throw new TalosApiError({ code: AppProtocol.ErrorCode.Conflict, message: "Context is compacting. Wait for it to finish before sending.", localization: null });
  }
  return client;
}
