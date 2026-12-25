import type { SessionActiveTurnResponse, SessionHistoryResponse } from "@talos/sdk-browser";
import { useAppStore } from "@/shared/store/app-store";
import { clearInactiveTurnSnapshot, restoreActiveTurn } from "./stream-events";

export interface TimelineRecoveryResult {
  cursor: string | undefined;
  /** False when recovery returned stale/unproven data and did not advance cursor or settle state. */
  progressed: boolean;
}

/**
 * Reconcile a lagged or cursor-expired recovery snapshot against CURRENT local
 * stream state before mutating anything.
 *
 * - Never wipes active streaming blocks on stale or all-empty reads unless the
 *   matching Turn is confirmed settled in History.
 * - On `cursorExpired`, never reuses the rejected cursor; resumes from a valid
 *   ActiveTurn / History boundary or `undefined` so notices can be caught up.
 */
export function applyTimelineRecoverySnapshot(params: {
  sessionId: string;
  generationScopeKey: string;
  current: SessionActiveTurnResponse;
  history: SessionHistoryResponse;
  rejectedCursor: string | undefined;
  cursorExpired: boolean;
}): TimelineRecoveryResult {
  const { sessionId, generationScopeKey, current, history, rejectedCursor, cursorExpired } = params;
  const localStream = useAppStore.getState().streams[sessionId];
  const localSeq = localStream?.lastEventSeq ?? 0;
  const localTurnId = localStream?.activeTurnId;
  const historyMaxSeq = history.data.at(-1)?.completedEventSeq ?? 0;
  const remoteActive = current.activeTurn;
  const remoteActiveCompleted = Boolean(
    remoteActive && history.data.some((turn) => turn.identity.turnId === remoteActive.identity.turnId),
  );
  const localTurnSettledByHistory = Boolean(
    localTurnId && history.data.some((turn) => turn.identity.turnId === localTurnId),
  );
  const canSettleLocalStream =
    localTurnSettledByHistory || (!localTurnId && historyMaxSeq >= localSeq && historyMaxSeq > 0);

  // While streaming, never wipe live blocks unless the matching Turn is confirmed settled.
  if (localStream?.isStreaming && !canSettleLocalStream) {
    if (remoteActive && !remoteActiveCompleted && remoteActive.lastEventSeq >= localSeq) {
      restoreActiveTurn(sessionId, remoteActive, undefined, generationScopeKey);
      const nextCursor = remoteActive.lastEventId;
      return { cursor: nextCursor, progressed: nextCursor !== rejectedCursor || remoteActive.lastEventSeq > localSeq };
    }
    if (cursorExpired) {
      // Never reuse the rejected expired cursor; resume from a valid boundary or empty cursor.
      const fallbackCursor = history.lastStableEventId ?? undefined;
      const nextCursor = fallbackCursor === rejectedCursor ? undefined : fallbackCursor;
      return { cursor: nextCursor, progressed: nextCursor !== rejectedCursor };
    }
    return { cursor: localStream.lastEventId ?? rejectedCursor, progressed: false };
  }

  // Idle local state: reject strictly older snapshots unless cursor expired.
  if (!localStream?.isStreaming && Math.max(historyMaxSeq, remoteActive?.lastEventSeq ?? 0) < localSeq) {
    if (cursorExpired) {
      const fallbackCursor = history.lastStableEventId ?? undefined;
      const nextCursor = fallbackCursor === rejectedCursor ? undefined : fallbackCursor;
      return { cursor: nextCursor, progressed: nextCursor !== rejectedCursor };
    }
    return { cursor: localStream?.lastEventId ?? rejectedCursor, progressed: false };
  }

  // Single unified reset + restore exit once settlement or forward coverage is confirmed.
  clearInactiveTurnSnapshot(sessionId, "settled_by_history");
  useAppStore.getState().resetLiveResponse(sessionId, { clearNotices: true });
  let nextCursor = history.lastStableEventId ?? undefined;
  useAppStore.getState().setStreamMeta(sessionId, {
    pendingPlacementNotices: undefined,
    pendingAutomationInputs: undefined,
    lastEventId: nextCursor,
    lastEventSeq: historyMaxSeq,
    lastSequence: undefined,
  });
  if (remoteActive && !remoteActiveCompleted) {
    restoreActiveTurn(sessionId, remoteActive, undefined, generationScopeKey);
    nextCursor = remoteActive.lastEventId;
  }
  if (cursorExpired && nextCursor === rejectedCursor) {
    nextCursor = undefined;
  }
  return {
    cursor: nextCursor,
    progressed: !cursorExpired || nextCursor !== rejectedCursor,
  };
}
