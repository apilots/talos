import type { QueryClient } from "@tanstack/react-query";
import { AppProtocol, TalosApiError, type SessionHistoryResponse } from "@talos/sdk-browser";
import { i18n } from "@/shared/i18n/setup";
import { cancelActiveTurn } from "./api";
import { chatKeys } from "./hooks/chat-query-keys";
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

export async function interruptSession(
  cache: QueryClient, scope: string, sessionId: string, turnId: string, request: boolean,
) {
  const history = chatKeys.sessionHistory(scope, sessionId);
  const outcome = await cancelActiveTurn(sessionId, turnId);
  if (request) {
    const keys = [history, chatKeys.delegations(scope, sessionId)];
    // Fence older reads before reconciling the in-place change, including the
    // initial delegation fetch when there is no cached snapshot to invalidate.
    await Promise.all(keys.map(queryKey => cache.cancelQueries({ queryKey })));
    if (outcome.type !== "completed") {
      cache.setQueryData<SessionHistoryResponse>(history, current => stopped(current, turnId));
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
