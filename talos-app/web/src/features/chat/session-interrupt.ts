import type { SessionStopTarget } from "./session-execution";
import { useMutation, useMutationState, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { AppProtocol, TalosApiError, type SessionHistoryResponse } from "@talos/sdk-browser";
import { i18n } from "@/shared/i18n/setup";
import { cancelActiveTurn } from "./api";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { useSessionQueryInvalidation } from "./hooks/useSessionQueryInvalidation";
import { chatKeys, invalidateSessionsQueries, useConnectionKey } from "./hooks/chat-query-keys";
import { primaryProgress } from "./primary-progress";

// The server changes the handoff in place. A tail refresh cannot replace a
// notice that was loaded on an older page. Only touch the matching open request.
function stopped(history: SessionHistoryResponse | undefined, requestId: string): SessionHistoryResponse | undefined {
  if (!history) return;
  const id = primaryProgress(history).work.get(requestId)?.id;
  if (!id) return history;
  const data = history.data.map(turn => {
    if (!turn.notices.some(entry => entry.eventId === id)) return turn;
    const notices = turn.notices.map(entry => {
      if (entry.eventId !== id) return entry;
      const updated = structuredClone(entry);
      const event = updated.event;
      if (event.type === "systemNotice" && event.data.notice.content.type === "primaryOutcome") {
        event.data.notice.content.data.kind = "stopped";
      }
      return updated;
    });
    return { ...turn, notices };
  });
  return { ...history, data };
}

// Activity and the composer can stop different requests in the same Session.
export function usePendingInterrupts(scope: string, sessionId: string) {
  return useMutationState({
    filters: { mutationKey: chatKeys.interrupt(scope, sessionId), status: "pending" },
    select: mutation => mutation.state.variables as SessionStopTarget,
  });
}

export async function interruptSession(
  cache: QueryClient, scope: string, sessionId: string, { type, id }: SessionStopTarget,
) {
  const history = chatKeys.sessionHistory(scope, sessionId);
  const outcome = await cancelActiveTurn(sessionId, id);
  if (type === "request") {
    const keys = [history, chatKeys.delegations(scope, sessionId)];
    // Fence older reads before reconciling the in-place change, including the
    // initial delegation fetch when there is no cached snapshot to invalidate.
    await Promise.all(keys.map(queryKey => cache.cancelQueries({ queryKey })));
    if (outcome.type !== "completed") {
      cache.setQueryData<SessionHistoryResponse>(history, current => stopped(current, id));
    }
    await Promise.all(keys.map(queryKey => cache.invalidateQueries({ queryKey })));
  }
  if (outcome.type === "cleanupUnconfirmed") {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.RunCleanupUnconfirmed,
      message: i18n.t("errors:cleanupUnconfirmed"), localization: null,
    });
  }
}

// Both Activity and the composer own the same foreground cancellation.
// Snapshot-only observers follow the refreshed server state without creating a stream.
export function useSessionInterrupt(sessionId: string) {
  const scope = useConnectionKey();
  const cache = useQueryClient();
  const { invalidateSessionQueries } = useSessionQueryInvalidation(sessionId);
  return useMutation({
    mutationKey: chatKeys.interrupt(scope, sessionId),
    mutationFn: async (target: SessionStopTarget) => {
      const state = useAppStore.getState();
      const stream = state.streams[sessionId];
      if (target.type === "turn" && stream?.isStreaming && stream.activeTurnId === target.id &&
          connectionScope(state.connection) === scope) {
        state.setStreamMeta(sessionId, { connectionState: "cancelling" });
      }
      await interruptSession(cache, scope, sessionId, target);
    },
    // An unconfirmed stop can leave the Turn running or already settled.
    // Reconcile both reads even when the cancel RPC failed.
    onSettled: async (_, _error, target) => {
      if (target.type === "request") return invalidateSessionsQueries(cache);
      await Promise.all([
        invalidateSessionQueries(),
        cache.invalidateQueries({ queryKey: chatKeys.sessionHistory(scope, sessionId) }),
      ]);
    },
    onError: (error, target) => {
      const state = useAppStore.getState();
      const stream = state.streams[sessionId];
      if (target.type !== "turn" || connectionScope(state.connection) !== scope ||
          stream?.connectionState !== "cancelling" || stream.activeTurnId !== target.id) return;
      // A failed command does not end a connected Turn. The caller surfaces
      // the mutation error while the subscription keeps its live state.
      if (stream.observationConnected) {
        state.setStreamMeta(sessionId, { connectionState: "streaming" });
        return;
      }
      state.setStreamError(sessionId, userVisibleError(error, "Failed to stop response."));
      state.setSessionStatus(sessionId, "error");
    },
  });
}
