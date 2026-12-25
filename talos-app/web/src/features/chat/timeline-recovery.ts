import type { SessionActiveTurnResponse, SessionHistoryResponse } from "@talos/sdk-browser";
import { useAppStore } from "@/shared/store/app-store";
import { clearInactiveTurnSnapshot, restoreActiveTurn } from "./stream-events";
import { readProtocolHistoryGeneration } from "./hooks/rowIdentityLedger";

/**
 * Reconcile a lagged / cursor-expired recovery snapshot against CURRENT local
 * stream state before replacing anything.
 * Stale or empty remote reads during active streaming never wipe local blocks.
 */
export function applyTimelineRecoverySnapshot(params: {
  sessionId: string;
  generationScopeKey: string;
  activeGeneration: number;
  current: SessionActiveTurnResponse;
  history: SessionHistoryResponse;
  fallbackCursor: string | undefined;
}): string | undefined {
  const { sessionId, generationScopeKey, activeGeneration, current, history, fallbackCursor } = params;
  const currentGen = readProtocolHistoryGeneration(current);
  const historyGen = readProtocolHistoryGeneration(history);
  const localStream = useAppStore.getState().streams[sessionId];
  const localSeq = localStream?.lastEventSeq ?? 0;
  const localTurnId = localStream?.activeTurnId;
  const historyMaxSeq = history.data.at(-1)?.completedEventSeq ?? 0;
  const remoteActive = current.activeTurn;
  const generationAdvanced =
    (currentGen !== undefined && currentGen > activeGeneration) ||
    (historyGen !== undefined && historyGen > activeGeneration);
  const localTurnCompletedInHistory = Boolean(
    localTurnId && history.data.some((turn) => turn.identity.turnId === localTurnId),
  );
  const remoteIsEmptyReset =
    !remoteActive && history.data.length === 0 && current.lastCompletedEventSeq === 0 && current.latestEventId === null;
  const remoteActiveIsStale = Boolean(remoteActive && remoteActive.lastEventSeq < localSeq);
  const remoteHistoryIsStale = !remoteIsEmptyReset && historyMaxSeq < localSeq;

  if (localStream?.isStreaming && !generationAdvanced && !localTurnCompletedInHistory && !remoteIsEmptyReset) {
    if (remoteActive && !remoteActiveIsStale && !history.data.some((t) => t.identity.turnId === remoteActive.identity.turnId)) {
      restoreActiveTurn(sessionId, remoteActive, currentGen, generationScopeKey);
      return remoteActive.lastEventId;
    }
    if (remoteActiveIsStale || remoteHistoryIsStale) {
      return localStream.lastEventId ?? fallbackCursor;
    }
    clearInactiveTurnSnapshot(sessionId, "settled_by_history");
    useAppStore.getState().resetLiveResponse(sessionId, { clearNotices: true });
    const cursor = history.lastStableEventId ?? undefined;
    useAppStore.getState().setStreamMeta(sessionId, {
      pendingPlacementNotices: undefined,
      pendingAutomationInputs: undefined,
      lastEventId: cursor,
      lastEventSeq: historyMaxSeq,
      lastSequence: undefined,
    });
    return cursor;
  }

  if (!generationAdvanced && !remoteIsEmptyReset && Math.max(historyMaxSeq, remoteActive?.lastEventSeq ?? 0) < localSeq) {
    return localStream?.lastEventId ?? fallbackCursor;
  }

  clearInactiveTurnSnapshot(sessionId, generationAdvanced ? "generation_reset" : "settled_by_history");
  useAppStore.getState().resetLiveResponse(sessionId, { clearNotices: true });
  let cursor = history.lastStableEventId ?? undefined;
  useAppStore.getState().setStreamMeta(sessionId, {
    pendingPlacementNotices: undefined,
    pendingAutomationInputs: undefined,
    lastEventId: cursor,
    lastEventSeq: historyMaxSeq,
    lastSequence: undefined,
  });
  if (remoteActive && !history.data.some((turn) => turn.identity.turnId === remoteActive.identity.turnId)) {
    restoreActiveTurn(sessionId, remoteActive, currentGen, generationScopeKey);
    cursor = remoteActive.lastEventId;
  }
  return cursor;
}
